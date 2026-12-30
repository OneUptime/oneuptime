//! A file's mode and its owner, which Unix keeps and Windows does not.
//!
//! A OneUptime server runs on Linux. `oneuptime-cli` is built from this crate as well, for
//! `oneuptime doctor kubernetes`, and runs on the computer of whoever asks, a Windows one too.
//! There a file takes the access rules of its folder: nothing is set, and nothing can be told.

pub(crate) use system::*;

#[cfg(unix)]
mod system {
    use std::fs::{self, File, Metadata, OpenOptions, Permissions};
    use std::io;
    use std::os::unix::fs::{fchown, symlink, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    /// A file's permission bits, with set-user-ID, set-group-ID and sticky.
    pub(crate) fn mode_of(meta: &Metadata) -> Option<u32> {
        Some(meta.mode() & 0o7777)
    }

    /// The id of the user a file belongs to.
    pub(crate) fn owner_of(meta: &Metadata) -> Option<u32> {
        Some(meta.uid())
    }

    /// `options`, with the mode of a file they create.
    pub(crate) fn with_mode(options: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
        options.mode(mode)
    }

    /// Gives the file or folder at `path` this mode (`chmod`).
    pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// Gives an open file this mode (`fchmod`).
    pub(crate) fn set_file_mode(file: &File, mode: u32) -> io::Result<()> {
        file.set_permissions(Permissions::from_mode(mode))
    }

    /// Gives an open file to the user and group `meta`'s belongs to (`fchown`): only root may.
    pub(crate) fn set_file_owner(file: &File, meta: &Metadata) -> io::Result<()> {
        fchown(file, Some(meta.uid()), Some(meta.gid()))
    }

    /// Makes `link` a symbolic link to the file `target`.
    pub(crate) fn link_to(target: &str, link: &Path) -> io::Result<()> {
        symlink(target, link)
    }
}

#[cfg(windows)]
mod system {
    use std::fs::{File, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::symlink_file;
    use std::path::Path;

    pub(crate) fn mode_of(_: &Metadata) -> Option<u32> {
        None
    }

    pub(crate) fn owner_of(_: &Metadata) -> Option<u32> {
        None
    }

    pub(crate) fn with_mode(options: &mut OpenOptions, _: u32) -> &mut OpenOptions {
        options
    }

    pub(crate) fn set_mode(_: &Path, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn set_file_mode(_: &File, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn set_file_owner(_: &File, _: &Metadata) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn link_to(target: &str, link: &Path) -> io::Result<()> {
        symlink_file(target, link)
    }
}
