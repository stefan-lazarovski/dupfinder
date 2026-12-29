//! Differences between Windows and Linux.

use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};

/// Identifies a physical file, whatever name it was opened by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    volume: u64,
    index: u64,
}

/// The app's data folder. It may not exist yet. Not called just "dupfinder", because that is the
/// folder the Windows installer puts the program in.
pub fn data_dir() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value: &OsString| !value.is_empty());
    let base = if cfg!(windows) {
        PathBuf::from(set("LOCALAPPDATA")?)
    } else {
        match set("XDG_DATA_HOME") {
            Some(dir) => dir.into(),
            None => Path::new(&set("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("dupfinder-data"))
}

pub use imp::{
    file_id, is_online_only, link_count, move_new, open_for_move, open_locked, path_from_bytes,
    path_to_bytes, show_in_folder,
};

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_SHARE_DELETE, FILE_SHARE_READ,
        GetFileInformationByHandle, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    use super::*;

    /// Reading such a file would download it.
    pub fn is_online_only(metadata: &Metadata) -> bool {
        const ONLINE: u32 = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN;
        metadata.file_attributes() & ONLINE != 0
    }

    fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for as long as `file` is borrowed, and `info` is a
        // valid place for the result.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    /// How many names (hard links) the file has.
    pub fn link_count(file: &File) -> io::Result<u64> {
        Ok(information(file)?.nNumberOfLinks.into())
    }

    /// Opens a file for reading. While it is open, no program can change it, but it can be moved.
    pub fn open_for_move(path: &Path) -> io::Result<File> {
        let share = FILE_SHARE_READ | FILE_SHARE_DELETE;
        File::options().read(true).share_mode(share).open(path)
    }

    /// Opens a file for reading. While it is open, no program can change, move or delete it.
    pub fn open_locked(path: &Path) -> io::Result<File> {
        File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
    }

    /// Moves a file within one drive. Fails if the target exists. The standard library's rename
    /// would replace it.
    pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let wide =
            |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain(Some(0)).collect() };
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both strings end with a zero and outlive the call.
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Opens Explorer with the file selected.
    pub fn show_in_folder(path: &Path) -> io::Result<()> {
        // Explorer does not know the prefix for long paths.
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        let prefix = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        let plain = if let Some(share) = wide.strip_prefix(&prefix(r"\\?\UNC\")[..]) {
            [prefix(r"\\"), share.to_vec()].concat()
        } else {
            let rest = wide.strip_prefix(&prefix(r"\\?\")[..]);
            rest.unwrap_or(&wide).to_vec()
        };
        // Explorer reads its arguments in its own way: the quotes go around the path only. A
        // path cannot contain quotes itself.
        let mut argument = OsString::from("/select,\"");
        argument.push(OsString::from_wide(&plain));
        argument.push("\"");
        Command::new("explorer.exe").raw_arg(argument).spawn()?;
        Ok(())
    }

    pub fn file_id(file: &File) -> io::Result<FileId> {
        let info = information(file)?;
        Ok(FileId {
            volume: info.dwVolumeSerialNumber.into(),
            index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        })
    }

    /// Lossless, even for names that are not valid Unicode.
    pub fn path_to_bytes(path: &Path) -> Vec<u8> {
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
        let wide: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        OsString::from_wide(&wide).into()
    }
}

#[cfg(not(windows))]
mod imp {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;

    use super::*;

    /// There is no common way to mark such files outside Windows.
    pub fn is_online_only(_metadata: &Metadata) -> bool {
        false
    }

    /// How many names (hard links) the file has.
    pub fn link_count(file: &File) -> io::Result<u64> {
        Ok(file.metadata()?.nlink())
    }

    /// Opens a file for reading. Linux cannot keep other programs from changing it.
    pub fn open_for_move(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Opens a file for reading. Linux cannot keep other programs from changing it.
    pub fn open_locked(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Moves a file within one drive. Fails if the target exists, which a rename would replace.
    /// If interrupted, the file can end up with both names.
    pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }

    /// Opens the folder that holds the file.
    pub fn show_in_folder(path: &Path) -> io::Result<()> {
        let folder = path.parent().unwrap_or(path);
        Command::new("xdg-open").arg(folder).spawn()?;
        Ok(())
    }

    pub fn file_id(file: &File) -> io::Result<FileId> {
        let metadata = file.metadata()?;
        Ok(FileId {
            volume: metadata.dev(),
            index: metadata.ino(),
        })
    }

    /// Lossless, even for names that are not valid Unicode.
    pub fn path_to_bytes(path: &Path) -> Vec<u8> {
        path.as_os_str().as_bytes().to_vec()
    }

    pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
        OsString::from_vec(bytes.to_vec()).into()
    }
}
