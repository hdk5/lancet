//! The paths in the game's file lists, checked before anything is done with them.

use std::str::FromStr;

/// The path of one of the game's files or folders, relative to the install folder, with `/` between
/// segments on every system, as in the file list and in URLs.
///
/// It's safe to write to: the text in it is private to this module, so the only way to get one from
/// a text is `parse`, which checks it. [`disk_path`](crate::core::plan::disk_path) gives the path on
/// disk.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct GamePath(String);

/// What's wrong with a path in a file list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathProblem {
    /// It has no segments.
    Empty,
    /// It has a `.` or `..` segment.
    DotSegment,
    /// It has a character Windows doesn't allow in names.
    ForbiddenCharacter,
    /// It has a segment longer than the 255 characters NTFS allows.
    LongSegment,
    /// It has a segment that ends in a dot or a space, which Windows drops.
    TrailingDotOrSpace,
    /// It has a name Windows reads as a device.
    DeviceName,
}

impl FromStr for GamePath {
    type Err = PathProblem;

    /// Takes the non-empty segments, with one `/` between them. Rejects paths that could point
    /// outside the install folder or that Windows would read as something else.
    fn from_str(raw: &str) -> Result<Self, PathProblem> {
        let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return Err(PathProblem::Empty);
        }
        if let Some(problem) = segments.iter().find_map(|s| bad_segment(s)) {
            return Err(problem);
        }
        Ok(GamePath(segments.join("/")))
    }
}

impl GamePath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The folder it's in, unless that's the install folder itself.
    pub fn folder(&self) -> Option<GamePath> {
        // No need to check it again: its segments were checked as part of this path.
        let (folder, _) = self.0.rsplit_once('/')?;
        Some(GamePath(folder.into()))
    }
}

/// What's wrong with a path segment, if anything.
fn bad_segment(segment: &str) -> Option<PathProblem> {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    // What Windows doesn't allow in a name, besides `/`, which separates segments.
    const FORBIDDEN: [char; 8] = ['\\', ':', '<', '>', '"', '|', '?', '*'];
    if segment == "." || segment == ".." {
        return Some(PathProblem::DotSegment);
    }
    if segment.contains(FORBIDDEN) || segment.chars().any(char::is_control) {
        return Some(PathProblem::ForbiddenCharacter);
    }
    // NTFS counts a name's length in UTF-16 code units.
    if segment.encode_utf16().count() > 255 {
        return Some(PathProblem::LongSegment);
    }
    if segment.ends_with(['.', ' ']) {
        return Some(PathProblem::TrailingDotOrSpace);
    }
    // Windows reads `NUL`, `nul.txt` or `COM1 .log` as a device.
    let stem = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    if RESERVED.contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Some(PathProblem::DeviceName);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders() {
        let folder = |path: &str| path.parse::<GamePath>().unwrap().folder();
        assert_eq!(folder("/a/b/x.dll"), Some("a/b".parse().unwrap()));
        assert_eq!(folder("/x.dll"), None);
    }

    #[test]
    fn unsafe_paths_rejected() {
        let parse = |path: &str| path.parse::<GamePath>();
        assert_eq!(parse("//a//b.dll").unwrap().as_str(), "a/b.dll");
        for ok in [
            "/console",
            "/a/icon.d",
            "/COM0",
            "/COM10",
            "/.hidden",
            "/a b/c",
            "/[x] #1 (copy).png",
        ] {
            assert!(parse(ok).is_ok(), "{ok:?}");
        }
        // Up to 255 UTF-16 code units per segment, as NTFS counts them.
        let longest = format!("/a/{}", "é".repeat(255));
        assert!(parse(&longest).is_ok());
        assert_eq!(parse(&format!("{longest}x")), Err(PathProblem::LongSegment));
        use PathProblem::*;
        for (bad, problem) in [
            ("", Empty),
            ("/", Empty),
            ("//", Empty),
            ("/a/../b", DotSegment),
            ("/./a", DotSegment),
            ("C:/x", ForbiddenCharacter),
            ("/a\\..\\b", ForbiddenCharacter),
            ("//server\\share", ForbiddenCharacter),
            ("/a<b", ForbiddenCharacter),
            ("/a>b", ForbiddenCharacter),
            ("/a\"b", ForbiddenCharacter),
            ("/a|b", ForbiddenCharacter),
            ("/a?b", ForbiddenCharacter),
            ("/a*b", ForbiddenCharacter),
            ("/a\tb", ForbiddenCharacter),
            ("/a/b.", TrailingDotOrSpace),
            ("/a/b ", TrailingDotOrSpace),
            ("/a./b", TrailingDotOrSpace),
            ("/CON", DeviceName),
            ("/a/nul.txt", DeviceName),
            ("/Com1", DeviceName),
            ("/lpt9.log", DeviceName),
            ("/aux .txt", DeviceName),
        ] {
            assert_eq!(parse(bad), Err(problem), "{bad:?}");
        }
    }
}
