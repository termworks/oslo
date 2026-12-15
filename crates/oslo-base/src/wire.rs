//! Where a tool's control socket lives, and how a message on it is framed.
//!
//! One module because the two facts have exactly one job between them: letting two processes that
//! were written separately meet. A client that computes the path differently from the server finds
//! nothing; a reader that frames differently from the writer desynchronises on the first message.
//! Both belong in one place that each side reads rather than restates.
//!
//! # The path
//!
//! ```text
//! $XDG_RUNTIME_DIR/<tool>/<session>.sock
//! ```
//!
//! Falls back to `/tmp/<tool>-<uid>/<session>.sock` when `$XDG_RUNTIME_DIR` is unset.
//!
//! # The frame
//!
//! Four bytes of big-endian length, then that many bytes of body. A stream has no message
//! boundaries, and every reader that does without a length prefix ends up inventing a delimiter and
//! then escaping it.

use std::path::PathBuf;

/// Bytes of length prefix on every frame.
pub const HEADER: usize = 4;

/// Maximum incoming request payload in bytes.
pub const MAX_REQUEST: usize = 64 * 1024;

/// What `sockaddr_un.path` holds, including the terminator.
///
/// A hard kernel limit, and low enough to reach by accident: a long `$XDG_RUNTIME_DIR`, a session
/// id and a `.sock` add up. `bind` truncates silently at 108 and then fails with "address already
/// in use" pointing at a path that is not the one asked for, which is a bad half-hour for whoever
/// meets it. [`too_long`] is the check that turns it into a sentence.
pub const MAX_SOCKET_PATH: usize = 108;

/// The largest body either side will read or write.
///
/// A control socket serves occasional questions, not traffic: a request is a small table of
/// arguments and an answer is a list of flat records. This is the ceiling that stops one
/// pathological call allocating without end, on both sides of the connection.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// Current process real UID.
pub fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

/// `$XDG_RUNTIME_DIR/<tool>`, or `/tmp/<tool>-<uid>` when unset.
pub fn tool_dir(tool: &str) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join(tool),
        None => PathBuf::from(format!("/tmp/{tool}-{}", uid())),
    }
}

/// Socket path for `tool` and `session` (`None` uses this process's session id).
pub fn socket_path(tool: &str, session: Option<&str>) -> PathBuf {
    let session = session
        .map(str::to_string)
        .unwrap_or_else(crate::track::session::id);
    tool_dir(tool).join(format!("{session}.sock"))
}

/// Whether `path` is past what a unix socket address can hold — see [`MAX_SOCKET_PATH`].
///
/// Checked in bytes rather than characters, because that is what the kernel copies.
pub fn too_long(path: &std::path::Path) -> bool {
    path.as_os_str().len() >= MAX_SOCKET_PATH
}

/// The four-byte header for a body of `len`.
pub fn header(len: usize) -> [u8; HEADER] {
    (len as u32).to_be_bytes()
}

/// The body length a header names, or `None` when it exceeds [`MAX_FRAME`].
pub fn body_len(head: [u8; HEADER]) -> Option<usize> {
    let len = u32::from_be_bytes(head) as usize;
    (len <= MAX_FRAME).then_some(len)
}

/// The request length a header names, or `None` when it exceeds [`MAX_REQUEST`].
pub fn request_len(head: [u8; HEADER]) -> Option<usize> {
    let len = u32::from_be_bytes(head) as usize;
    (len <= MAX_REQUEST).then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path is per tool and per session, so two shells do not share a socket and two tools do
    /// not collide.
    #[test]
    fn a_socket_path_names_its_tool_and_session() {
        let one = socket_path("oslo", Some("session-one"));
        let two = socket_path("oslo", Some("session-two"));
        let other = socket_path("hexe", Some("session-one"));

        assert!(one.ends_with("oslo/session-one.sock"), "{one:?}");
        assert!(
            !one.to_string_lossy().contains("/onix/"),
            "no /onix/ prefix: {one:?}"
        );
        assert_ne!(one, two, "two sessions of one tool are two sockets");
        assert_ne!(one, other, "two tools are two sockets");
        assert_eq!(one.parent(), two.parent(), "and one directory per tool");
    }

    /// The address limit is checked, because `bind` truncates silently rather than refusing.
    #[test]
    fn an_over_long_socket_path_is_recognised() {
        let short = socket_path("oslo", Some("s"));
        assert!(!too_long(&short), "{short:?} should fit");

        let long = std::path::PathBuf::from("/tmp").join("x".repeat(MAX_SOCKET_PATH));
        assert!(
            too_long(&long),
            "{} bytes should not",
            long.as_os_str().len()
        );

        // The boundary itself: 108 is one too many, since the address includes a terminator.
        let edge = std::path::PathBuf::from("y".repeat(MAX_SOCKET_PATH - 1));
        assert!(!too_long(&edge));
        assert!(too_long(&std::path::PathBuf::from(
            "y".repeat(MAX_SOCKET_PATH)
        )));
    }

    /// A header round-trips, and one naming more than the ceiling is refused rather than clamped.
    #[test]
    fn a_frame_header_round_trips_and_a_huge_one_is_refused() {
        assert_eq!(body_len(header(0)), Some(0));
        assert_eq!(body_len(header(1)), Some(1));
        assert_eq!(body_len(header(MAX_FRAME)), Some(MAX_FRAME));
        assert_eq!(body_len((MAX_FRAME as u32 + 1).to_be_bytes()), None);
        assert_eq!(body_len(u32::MAX.to_be_bytes()), None);
        assert_eq!(request_len(header(MAX_REQUEST)), Some(MAX_REQUEST));
        assert_eq!(request_len((MAX_REQUEST as u32 + 1).to_be_bytes()), None);
    }
}
