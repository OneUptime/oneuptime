//! The certificate files, written as the Node sidecar writes them: whole or
//! not at all, a certificate `0644` and a private key exactly `0600`, and
//! the key given to nginx's workers when this runs as root.

use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use ou_ingress::files::{
    ensure_private, error_code, node_error, write_atomically, write_if_changed, KeyOwner,
    NginxOwner, NoOwner, CERTIFICATE_FILE_MODE, PRIVATE_KEY_FILE_MODE,
};

use crate::support::{mode_of, TestResult};

fn folder() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("certificate-files-")
        .tempdir()
}

fn names_in(folder: &Path) -> io::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(folder)?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

#[test]
fn a_certificate_is_0644_and_a_key_exactly_0600_whatever_was_there_and_no_temporary_file_is_left(
) -> TestResult {
    let folder = folder()?;
    let certificate = folder.path().join("a.crt");
    let key = folder.path().join("a.key");
    // A key that was readable by everyone is not, once written over.
    std::fs::write(&key, "old")?;
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o666))?;
    write_atomically(&certificate, "certificate", false, &NoOwner)?;
    write_atomically(&key, "key", true, &NoOwner)?;
    assert_eq!(std::fs::read_to_string(&certificate)?, "certificate");
    assert_eq!(std::fs::read_to_string(&key)?, "key");
    assert_eq!(mode_of(&certificate)?, CERTIFICATE_FILE_MODE);
    assert_eq!(mode_of(&key)?, PRIVATE_KEY_FILE_MODE);
    assert_eq!(names_in(folder.path())?, ["a.crt", "a.key"]);
    Ok(())
}

#[test]
fn a_write_that_fails_says_why_as_node_says_it_and_leaves_no_temporary_file() -> TestResult {
    let folder = folder()?;
    // No folder to write the temporary file in.
    let nowhere = folder.path().join("missing").join("a.crt");
    let error = write_atomically(&nowhere, "certificate", false, &NoOwner)
        .err()
        .ok_or("written")?
        .to_string();
    let prefix = format!(
        "ENOENT: no such file or directory, open '{}/.a.crt.{}.",
        folder.path().join("missing").display(),
        std::process::id()
    );
    assert!(
        error.starts_with(&prefix) && error.ends_with(".tmp'"),
        "{error}"
    );
    // A folder where the file goes: written, and not renamed over it.
    let blocked = folder.path().join("b.crt");
    std::fs::create_dir(&blocked)?;
    let error = write_atomically(&blocked, "certificate", false, &NoOwner)
        .err()
        .ok_or("written")?
        .to_string();
    assert!(
        error.starts_with("EISDIR: illegal operation on a directory, rename '")
            && error.ends_with(&format!(" -> '{}'", blocked.display())),
        "{error}"
    );
    assert_eq!(names_in(folder.path())?, ["b.crt"]);
    Ok(())
}

#[test]
fn a_file_is_written_only_when_its_bytes_changed_and_an_unchanged_key_is_made_private_again(
) -> TestResult {
    let folder = folder()?;
    let key = folder.path().join("a.key");
    assert!(write_if_changed(&key, "key", true, &NoOwner)?);
    let inode = std::fs::metadata(&key)?.ino();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644))?;
    assert!(!write_if_changed(&key, "key", true, &NoOwner)?);
    assert_eq!(std::fs::metadata(&key)?.ino(), inode);
    assert_eq!(mode_of(&key)?, 0o600);
    // A certificate whose bytes did not change is left as it is.
    let certificate = folder.path().join("a.crt");
    assert!(write_if_changed(
        &certificate,
        "certificate",
        false,
        &NoOwner
    )?);
    std::fs::set_permissions(&certificate, std::fs::Permissions::from_mode(0o640))?;
    assert!(!write_if_changed(
        &certificate,
        "certificate",
        false,
        &NoOwner
    )?);
    assert_eq!(mode_of(&certificate)?, 0o640);
    assert!(write_if_changed(&certificate, "renewed", false, &NoOwner)?);
    assert_eq!(std::fs::read_to_string(&certificate)?, "renewed");
    Ok(())
}

#[test]
fn a_key_that_cannot_be_made_private_is_kept_as_it_is() -> TestResult {
    // Not there, and a file nobody may change the mode of.
    ensure_private(Path::new("/nonexistent/certificate.key"), &NoOwner);
    let stat = Path::new("/proc/self/stat");
    let before = mode_of(stat)?;
    ensure_private(stat, &NoOwner);
    assert_eq!(mode_of(stat)?, before);
    Ok(())
}

/// The ids of this process's user and group.
fn own_ids() -> (u32, u32) {
    (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    )
}

#[test]
fn keys_go_to_nginxs_workers_as_the_password_file_names_them_when_this_runs_as_root() -> TestResult
{
    let folder = folder()?;
    let key = folder.path().join("a.key");
    std::fs::write(&key, "key")?;
    let (uid, gid) = own_ids();
    let passwd = folder.path().join("passwd");
    std::fs::write(
        &passwd,
        format!(
            "# nginx:x:1:1\nroot:x:0:0:root:/root:/bin/sh\nnginx:x\nnginx:x:not-a-number:1:\n  nginx:x:{uid}:{gid}:nginx:/var/cache/nginx:/sbin/nologin  \n"
        ),
    )?;
    // As root: given to nginx's workers, here this process's own user, whose
    // ids are read once.
    let owner = NginxOwner::new(passwd.clone(), true);
    owner.give(&key);
    std::fs::remove_file(&passwd)?;
    owner.give(&key);
    let stats = std::fs::metadata(&key)?;
    assert_eq!((stats.uid(), stats.gid()), (uid, gid));
    assert!(format!("{owner:?}").contains("NginxOwner"));
    // A password file without nginx, or none at all, gives nothing.
    NginxOwner::new(passwd, true).give(&key);
    // Not root: nothing is given.
    NginxOwner::new(folder.path().join("missing"), false).give(&key);
    NoOwner.give(&key);
    Ok(())
}

#[test]
fn errors_have_the_codes_node_gives_them() {
    let code = |errno| error_code(&io::Error::from_raw_os_error(errno));
    assert_eq!(code(2), "ENOENT");
    assert_eq!(code(13), "EACCES");
    assert_eq!(code(21), "EISDIR");
    // One Node names that this does not: its number.
    assert_eq!(code(111), "E111");
    // One that is not the system's: what it says.
    assert_eq!(error_code(&io::Error::other("refused")), "refused");
}

#[test]
fn errors_say_what_libuv_says_or_what_the_system_says_in_lower_case() {
    let path = Path::new("/etc/nginx/certs/a.crt");
    assert_eq!(
        node_error(&io::Error::from_raw_os_error(28), "write", path),
        "ENOSPC: no space left on device, write '/etc/nginx/certs/a.crt'"
    );
    assert_eq!(
        node_error(&io::Error::from_raw_os_error(40), "open", path),
        "ELOOP: too many levels of symbolic links, open '/etc/nginx/certs/a.crt'"
    );
    assert_eq!(
        node_error(&io::Error::other(""), "open", path),
        ": , open '/etc/nginx/certs/a.crt'"
    );
}
