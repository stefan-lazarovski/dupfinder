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

/// The app's data folder. It may not exist yet.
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
    Some(base.join("dupfinder"))
}

pub use imp::{file_id, is_online_only, path_from_bytes, path_to_bytes};

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, GetFileInformationByHandle,
    };

    use super::*;

    /// Reading such a file would download it.
    pub fn is_online_only(metadata: &Metadata) -> bool {
        const ONLINE: u32 = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN;
        metadata.file_attributes() & ONLINE != 0
    }

    pub fn file_id(file: &File) -> io::Result<FileId> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open for as long as `file` is borrowed, and `info` is a
        // valid place for the result.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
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

    use super::*;

    /// There is no common way to mark such files outside Windows.
    pub fn is_online_only(_metadata: &Metadata) -> bool {
        false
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
