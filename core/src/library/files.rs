use super::{invalid, io_error, Result};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

pub fn child(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty() {
        return Err(invalid("Empty library path"));
    }
    let mut result = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(invalid("Invalid library path"));
        };
        result.push(name);
        match fs::symlink_metadata(&result) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(invalid("Symlinked library entries are not supported"))
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(io_error()),
        }
    }
    if result.exists()
        && !fs::canonicalize(&result)
            .map_err(|_| io_error())?
            .starts_with(root)
    {
        return Err(invalid("Library path escapes its root"));
    }
    Ok(result)
}

pub fn directory(root: &Path, relative: &Path) -> Result<PathBuf> {
    let target = child(root, relative)?;
    create_synced_directories(&target)?;
    child(root, relative)
}

pub(crate) fn create_root(root: &Path) -> Result<()> {
    if !root.is_absolute() {
        return Err(invalid("Library root must be an absolute path"));
    }
    create_synced_directories(root)
}

fn create_synced_directories(target: &Path) -> Result<()> {
    let mut missing = Vec::new();
    let mut current = target;
    while !current.exists() {
        missing.push(current.to_path_buf());
        current = current.parent().ok_or_else(io_error)?;
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(target).map_err(|_| io_error())?;
    for directory in missing.iter().rev() {
        sync_directory(directory)?;
        sync_directory(directory.parent().ok_or_else(io_error)?)?;
    }
    Ok(())
}

pub fn read(root: &Path, relative: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let path = child(root, relative)?;
    let metadata = fs::metadata(&path).map_err(|_| io_error())?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(invalid(
            "Library resource is not a regular file or exceeds its size limit",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| io_error())?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| io_error())?;
    if bytes.len() as u64 > max_bytes {
        return Err(invalid("Library resource grew beyond its size limit"));
    }
    Ok(bytes)
}

pub fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| io_error())?;
    #[cfg(not(unix))]
    let _ = path; // shortcut: std cannot fsync Windows directories; use native handles if power-loss durability is required.
    Ok(())
}

/// Only caller-derived, confined paths may be passed; never overwrite a symlink or follow an old .part.
pub fn atomic_write(root: &Path, relative: &Path, bytes: &[u8]) -> Result<()> {
    let target = child(root, relative)?;
    let part_relative = relative.with_extension(format!(
        "{}.part",
        relative
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("tmp")
    ));
    let part = child(root, &part_relative)?;
    if part.exists() {
        fs::remove_file(&part).map_err(|_| io_error())?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&part).map_err(|_| io_error())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| io_error())?;
    drop(file);
    fs::rename(&part, &target).map_err(|_| io_error())?;
    sync_directory(target.parent().ok_or_else(io_error)?)
}
