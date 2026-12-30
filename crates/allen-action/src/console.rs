//! Job log output, and the workflow commands the runner sends to GitHub.
//!
//! The GitHub runner treats any log line that starts with `::` as a command.
//! Text written by a model, or read by a tool from a file or a web page, must
//! not be able to issue commands such as `::add-mask::` or `::set-output`.
//! [`Console`] therefore brackets everything it did not author with
//! `::stop-commands::<token>`, using a token drawn from the operating
//! system's random source, and resumes command processing only for the lines
//! it writes itself.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};

/// Returns `bytes` random bytes as lowercase hexadecimal.
///
/// Reads `/dev/urandom`. Where that is unavailable it falls back to the
/// standard library's randomly keyed hasher, which is seeded from the
/// operating system once per process.
#[must_use]
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buffer))
        .is_ok();
    if !filled {
        for (index, chunk) in buffer.chunks_mut(8).enumerate() {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_usize(index);
            hasher.write_u32(std::process::id());
            let word = hasher.finish().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
    let mut hex = String::with_capacity(bytes * 2);
    for byte in buffer {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Escapes the message part of a workflow command.
#[must_use]
pub fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escapes a property value of a workflow command, such as a title.
#[must_use]
pub fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

/// Severity of an annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Shown in the log only when step debug logging is on.
    Debug,
    /// An informational annotation.
    Notice,
    /// A warning annotation.
    Warning,
    /// An error annotation.
    Error,
}

impl Level {
    const fn command(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Notice => "notice",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// Writer for the job log.
pub struct Console {
    out: Box<dyn Write + Send>,
    actions: bool,
    token: String,
    commands_stopped: bool,
    at_line_start: bool,
    group_open: bool,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console")
            .field("actions", &self.actions)
            .field("commands_stopped", &self.commands_stopped)
            .finish_non_exhaustive()
    }
}

impl Console {
    /// Creates a console over `out`. With `actions` false it writes plain
    /// text and no workflow commands, for use outside GitHub Actions.
    pub fn new(out: Box<dyn Write + Send>, actions: bool) -> Self {
        Self {
            out,
            actions,
            token: format!("allen-{}", random_hex(16)),
            commands_stopped: false,
            at_line_start: true,
            group_open: false,
        }
    }

    fn write_raw(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let _ = self.out.write_all(text.as_bytes());
        self.at_line_start = text.ends_with('\n');
    }

    fn break_line(&mut self) {
        if !self.at_line_start {
            self.write_raw("\n");
        }
    }

    fn resume_commands(&mut self) {
        if self.commands_stopped {
            self.break_line();
            let line = format!("::{}::\n", self.token);
            self.write_raw(&line);
            self.commands_stopped = false;
        }
    }

    fn command(&mut self, line: &str) {
        if !self.actions {
            return;
        }
        self.resume_commands();
        self.break_line();
        self.write_raw(line);
        self.write_raw("\n");
    }

    /// Writes text that came from a model or a tool, exactly as received.
    pub fn untrusted(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.actions && !self.commands_stopped {
            self.break_line();
            let line = format!("::stop-commands::{}\n", self.token);
            self.write_raw(&line);
            self.commands_stopped = true;
        }
        self.write_raw(text);
    }

    /// Ends the current line, if one is open, so later output starts on its own line.
    pub fn fresh_line(&mut self) {
        self.break_line();
    }

    /// Writes one line authored by the runner itself.
    pub fn line(&mut self, text: &str) {
        self.break_line();
        self.write_raw(text);
        self.write_raw("\n");
    }

    /// Opens a collapsible log group. The title may contain untrusted text.
    pub fn group(&mut self, title: &str) {
        self.end_group();
        if self.actions {
            self.command(&format!("::group::{}", escape_data(title)));
        } else {
            self.line(&format!("--- {}", title.replace(['\r', '\n'], " ")));
        }
        self.group_open = true;
    }

    /// Closes the open log group, if any.
    pub fn end_group(&mut self) {
        if self.group_open {
            if self.actions {
                self.command("::endgroup::");
            } else {
                self.break_line();
            }
            self.group_open = false;
        }
    }

    /// Emits an annotation, or a plain line outside GitHub Actions.
    pub fn annotate(&mut self, level: Level, title: &str, message: &str) {
        if self.actions {
            let line = if title.is_empty() || level == Level::Debug {
                format!("::{}::{}", level.command(), escape_data(message))
            } else {
                format!(
                    "::{} title={}::{}",
                    level.command(),
                    escape_property(title),
                    escape_data(message)
                )
            };
            self.command(&line);
        } else if level != Level::Debug {
            let prefix = if title.is_empty() {
                level.command().to_owned()
            } else {
                format!("{}: {title}", level.command())
            };
            self.line(&format!("{prefix}: {message}"));
        }
    }

    /// Asks the runner to mask `secret` wherever it appears in later log lines.
    pub fn mask(&mut self, secret: &str) {
        if secret.is_empty() {
            return;
        }
        // A multi-line value is masked line by line by the runner only if
        // each line is registered on its own.
        for part in secret.lines().filter(|part| !part.trim().is_empty()) {
            self.command(&format!("::add-mask::{}", escape_data(part)));
        }
    }

    /// Closes any open group, resumes command processing and flushes.
    pub fn finish(&mut self) {
        self.end_group();
        self.resume_commands();
        self.break_line();
        let _ = self.out.flush();
    }

    /// Flushes buffered output.
    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod testing {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// A writer whose contents tests can read back.
    #[derive(Clone, Default)]
    pub struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Capture {
        pub fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::testing::Capture;
    use super::*;

    fn console(actions: bool) -> (Console, Capture) {
        let capture = Capture::default();
        (Console::new(Box::new(capture.clone()), actions), capture)
    }

    #[test]
    fn random_hex_has_the_requested_length_and_varies() {
        let first = random_hex(16);
        let second = random_hex(16);
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert_eq!(random_hex(0), "");
        assert_eq!(random_hex(3).len(), 6);
    }

    #[test]
    fn escapes_follow_the_workflow_command_rules() {
        assert_eq!(escape_data("50% done\r\nnext"), "50%25 done%0D%0Anext");
        assert_eq!(escape_property("a:b,c%"), "a%3Ab%2Cc%25");
    }

    #[test]
    fn untrusted_text_cannot_issue_commands() {
        let (mut console, capture) = console(true);
        let token = console.token.clone();
        console.untrusted("partial line");
        console.untrusted("\n::set-output name=result::forged\n::add-mask::x");
        console.annotate(Level::Warning, "Heads up", "line one\nline two");
        console.finish();

        let text = capture.text();
        let lines: Vec<&str> = text.lines().collect();
        let stop = lines
            .iter()
            .position(|line| *line == format!("::stop-commands::{token}"))
            .unwrap();
        let resume = lines
            .iter()
            .position(|line| *line == format!("::{token}::"))
            .unwrap();
        let forged = lines
            .iter()
            .position(|line| line.starts_with("::set-output"))
            .unwrap();
        let mask = lines
            .iter()
            .position(|line| *line == "::add-mask::x")
            .unwrap();
        let warning = lines
            .iter()
            .position(|line| line.starts_with("::warning"))
            .unwrap();
        assert!(stop < forged && forged < resume, "{text}");
        assert!(stop < mask && mask < resume, "{text}");
        assert!(resume < warning, "{text}");
        assert_eq!(
            lines[warning],
            "::warning title=Heads up::line one%0Aline two"
        );
        assert_eq!(text.matches("::stop-commands::").count(), 1);
    }

    #[test]
    fn groups_escape_their_titles_and_close_before_the_next_opens() {
        let (mut console, capture) = console(true);
        console.group("read {\"path\":\"a\nb\"}\n::error::x");
        console.untrusted("file body");
        console.group("second");
        console.finish();
        let text = capture.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "::group::read {\"path\":\"a%0Ab\"}%0A::error::x");
        assert_eq!(text.matches("::endgroup::").count(), 2);
        assert_eq!(text.matches("::group::").count(), 2);
        assert!(!lines.iter().any(|line| line.starts_with("::error")));
        let first_end = lines.iter().position(|l| *l == "::endgroup::").unwrap();
        let second_open = lines.iter().position(|l| *l == "::group::second").unwrap();
        assert!(first_end < second_open);
    }

    #[test]
    fn masks_each_line_of_a_secret_and_skips_empty_ones() {
        let (mut console, capture) = console(true);
        console.mask("first-secret\n\nsecond%secret");
        console.mask("");
        console.finish();
        assert_eq!(
            capture.text(),
            "::add-mask::first-secret\n::add-mask::second%25secret\n"
        );
    }

    #[test]
    fn plain_mode_writes_no_workflow_commands() {
        let (mut console, capture) = console(false);
        console.mask("secret");
        console.group("tool read");
        console.untrusted("::warning::model text");
        console.annotate(Level::Error, "Failed", "reason");
        console.annotate(Level::Debug, "", "hidden");
        console.annotate(Level::Notice, "", "plain notice");
        console.finish();
        assert_eq!(
            capture.text(),
            "--- tool read\n::warning::model text\nerror: Failed: reason\nnotice: plain notice\n"
        );
    }

    #[test]
    fn debug_annotations_have_no_title() {
        let (mut console, capture) = console(true);
        console.annotate(Level::Debug, "ignored", "turn 1 done");
        console.finish();
        assert_eq!(capture.text(), "::debug::turn 1 done\n");
    }
}
