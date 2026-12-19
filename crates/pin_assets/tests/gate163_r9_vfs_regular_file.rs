//! #163 gate round 9: `Vfs::open_with_limits` refuses non-regular archive
//! paths (SPEC §3.5, R11, REQ-VIEW-006).
//!
//! FIFOs and Unix sockets exist on Unix only; the symlink and error-text
//! checks run on Windows too.

#[path = "fixtures/support.rs"]
mod support;
#[cfg(windows)]
#[path = "fixtures/win_links.rs"]
mod win_links;

use pin_assets::{AssetError, Vfs};
use support::*;

/// SPEC §3.5 / R11: a FIFO named `x.zip` is refused without being opened
/// (opening a FIFO for read would block forever).
#[cfg(unix)]
#[test]
fn fifo_named_zip_is_refused_without_blocking() {
    let dir = temp_dir("r9_fifo");
    let fifo = dir.join("x.zip");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo available");
    assert!(status.success());
    let err = Vfs::open(&fifo).expect_err("must be refused");
    assert_eq!(
        err,
        AssetError::Io(format!("{}: not a regular file", fifo.display()))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// R11: a socket named `x.pinbundle` is refused too.
#[cfg(unix)]
#[test]
fn socket_named_pinbundle_is_refused() {
    let dir = temp_dir("r9_sock");
    let sock = dir.join("x.pinbundle");
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let err = Vfs::open(&sock).expect_err("must be refused");
    assert_eq!(
        err,
        AssetError::Io(format!("{}: not a regular file", sock.display()))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// REQ-VIEW-006: a symlink to a regular archive still opens.
#[cfg(unix)]
#[test]
fn symlink_to_regular_archive_opens() {
    let dir = temp_dir("r9_link");
    let real = dir.join("real.zip");
    std::fs::write(&real, stored_zip(&[("table.toml", b"t")])).unwrap();
    let link = dir.join("link.zip");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(Vfs::open(&link).unwrap().list(), vec!["table.toml"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A Windows file symlink to a regular archive still opens (`metadata`
/// follows it to the regular file).
#[cfg(windows)]
#[test]
fn symlink_to_regular_archive_opens_on_windows() {
    let dir = temp_dir("r9_link");
    let real = dir.join("real.zip");
    std::fs::write(&real, stored_zip(&[("table.toml", b"t")])).unwrap();
    let link = dir.join("link.zip");
    if win_links::symlink_file(&real, &link) {
        assert_eq!(Vfs::open(&link).unwrap().list(), vec!["table.toml"]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A directory junction named `x.zip` is a folder, not an archive: it is
/// opened as a folder bundle (never read as zip bytes).
#[cfg(windows)]
#[test]
fn junction_named_zip_opens_as_a_folder() {
    let dir = temp_dir("r9_junction");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("table.toml"), b"t").unwrap();
    let link = dir.join("x.zip");
    win_links::junction(&real, &link);
    assert_eq!(Vfs::open(&link).unwrap().list(), vec!["table.toml"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// The non-archive error text is unchanged and precedes the new check.
#[test]
fn non_archive_error_text_unchanged() {
    let dir = temp_dir("r9_txt");
    let txt = dir.join("a.txt");
    std::fs::write(&txt, b"x").unwrap();
    assert_eq!(
        Vfs::open(&txt).err(),
        Some(AssetError::Io(format!(
            "{}: not a folder, .zip or .pinbundle",
            txt.display()
        )))
    );
    let _ = std::fs::remove_dir_all(dir);
}
