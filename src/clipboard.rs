//! Clipboard history, as a second searchable source for the launcher.
//!
//! This module deliberately knows nothing about GPUI or the island, same as
//! `launcher.rs`. It also doesn't watch the clipboard itself: the flake spawns
//! `cliphist` (fed by `wl-paste --watch`) as a background daemon, and this
//! just shells out to the `cliphist` binary to list, decode, and restore
//! entries. If `cliphist` isn't installed or isn't running, [`list`] simply
//! returns no entries rather than erroring, so the clipboard tab just looks
//! empty on a host that hasn't set it up.

use std::io::{self, Write};
use std::process::{Command, Stdio};

/// One entry from `cliphist list`.
#[derive(Clone)]
pub struct ClipEntry {
    /// The exact `<id>\t<preview>` line `cliphist list` printed. `cliphist
    /// decode` consumes this whole line (not just the id), so it is kept
    /// verbatim rather than parsed apart.
    raw_line: String,
    /// Just the preview text, for display.
    pub preview: String,
}

impl ClipEntry {
    /// Restores this entry to the live clipboard via `cliphist decode |
    /// wl-copy`, wired directly rather than through a shell so arbitrary
    /// clipboard content (including the binary image data `cliphist` also
    /// stores) never needs quoting.
    pub fn copy_to_clipboard(&self) -> io::Result<()> {
        let mut decode = Command::new("cliphist")
            .arg("decode")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;

        // Writing stdin and reading stdout from the same process can
        // deadlock once an entry (e.g. a copied image) is larger than the
        // pipe buffer: the child blocks writing output before we start
        // reading it, while we're still blocked writing its input. Writing
        // from a separate thread avoids that.
        let mut stdin = decode.stdin.take().expect("stdin was piped");
        let raw_line = self.raw_line.clone();
        let writer = std::thread::spawn(move || stdin.write_all(raw_line.as_bytes()));

        let decoded = decode.wait_with_output()?;
        let _ = writer.join();
        if !decoded.status.success() {
            return Err(io::Error::other("cliphist decode failed"));
        }

        let mut copy = Command::new("wl-copy").stdin(Stdio::piped()).spawn()?;
        copy.stdin
            .take()
            .expect("stdin was piped")
            .write_all(&decoded.stdout)?;
        let status = copy.wait()?;
        if !status.success() {
            return Err(io::Error::other("wl-copy failed"));
        }

        Ok(())
    }
}

/// Runs `cliphist list` and parses its output.
pub fn list() -> Vec<ClipEntry> {
    let Ok(output) = Command::new("cliphist").arg("list").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            let preview = line.split_once('\t').map_or(line, |(_, preview)| preview);
            ClipEntry {
                raw_line: line.to_string(),
                preview: preview.to_string(),
            }
        })
        .collect()
}

/// Same ranking scheme as `Catalog::search`: lowercase prefix matches first,
/// then lowercase substring matches, both in list order within their bucket.
pub fn search(entries: &[ClipEntry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..entries.len()).collect();
    }

    let mut prefix = Vec::new();
    let mut substring = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let preview = entry.preview.to_lowercase();
        if preview.starts_with(&query) {
            prefix.push(index);
        } else if preview.contains(&query) {
            substring.push(index);
        }
    }

    prefix.extend(substring);
    prefix
}
