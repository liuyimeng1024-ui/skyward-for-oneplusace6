//! Where the settings the pages keep between starts live: a file of the
//! recovery's own on /metadata, which every phone here has, which needs no
//! screen lock to open, and which is there before the data partition opens,
//! in fastboot too. Skyward keeps /metadata read-only; it is writable only
//! while the file is written.

use anyhow::{Context, Result};
use skyward_block::mount;
use skyward_ui::settings::{Kept, Settings};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;

const METADATA: &str = "/metadata";
const FOLDER: &str = "/metadata/skyward";
const FILE: &str = "/metadata/skyward/settings.json";
/// What a write goes into first, to be moved over the file whole.
const WRITING: &str = "/metadata/skyward/settings.json.new";

/// What the file holds. The recovery starts as well where it cannot be
/// read, as with /metadata damaged, so why goes to the kernel log.
pub fn read() -> Result<Kept> {
    match with_metadata(read_file) {
        Ok(kept) => Ok(kept),
        Err(e) => {
            skyward_sys::kmsg(&format!("the settings were not read: {e:#}"))?;
            Ok(Kept::Unreadable)
        }
    }
}

fn read_file() -> Result<Kept> {
    match fs::read_to_string(FILE) {
        Ok(text) => match Settings::read(&text) {
            Ok(settings) => Ok(Kept::Settings(settings)),
            Err(e) => {
                skyward_sys::kmsg(&format!("{FILE} does not read as settings, and is written afresh: {e:#}"))?;
                Ok(Kept::Nothing)
            }
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Kept::Nothing),
        Err(e) => Err(e).with_context(|| format!("read {FILE}")),
    }
}

/// Write `settings` whole: into a file beside theirs, flushed, then moved
/// over it, with /metadata writable only meanwhile.
pub fn write(settings: &Settings) -> Result<()> {
    with_metadata(|| {
        skyward_vab::metadata_writable(true)?;
        let wrote = write_file(settings);
        let back = skyward_vab::metadata_writable(false);
        wrote?;
        back
    })
}

fn write_file(settings: &Settings) -> Result<()> {
    fs::create_dir_all(FOLDER).with_context(|| format!("make {FOLDER}"))?;
    let mut file = File::create(WRITING).with_context(|| format!("make {WRITING}"))?;
    file.write_all(settings.text().as_bytes()).with_context(|| format!("write {WRITING}"))?;
    file.sync_all().with_context(|| format!("write {WRITING}"))?;
    fs::rename(WRITING, FILE).with_context(|| format!("move {WRITING} over {FILE}"))?;
    File::open(FOLDER).and_then(|folder| folder.sync_all()).with_context(|| format!("write {FOLDER}"))
}

/// Do `work` on /metadata, mounted read-only for the moment where it is not
/// mounted, as in fastboot, and taken away again after.
fn with_metadata<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    let at = Path::new(METADATA);
    if mount::is_mount_point(at)? {
        return work();
    }
    mount::mount_ro(&Path::new(skyward_block::BY_NAME).join("metadata"), at)?;
    let done = work();
    mount::umount(at)?;
    done
}

/// The screen lock the owner last opened their own files with, kept so that
/// the next start need not ask for it again: the user it belongs to, and
/// what they entered.
const UNLOCK: &str = "/metadata/skyward/unlock.txt";
const UNLOCK_WRITING: &str = "/metadata/skyward/unlock.txt.new";

/// What was entered last time, if it was kept and belongs to `user`.
///
/// It is what a user typed at their own screen lock, kept as they typed it:
/// anyone who can read /metadata can read it, which is what keeping it
/// means. The file is written only once a start has shown that it opens
/// the files it was entered for.
pub fn unlock_read() -> Result<Option<(u32, String)>> {
    let text = match fs::read_to_string(UNLOCK) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {UNLOCK}")),
    };
    let (user, code) = text.split_once('\n').context("unlock.txt holds no line break")?;
    let user = user.trim().parse::<u32>().with_context(|| format!("unlock.txt names no user: {user:?}"))?;
    Ok(Some((user, code.trim_end_matches('\n').to_string())))
}

/// Keep `code` as what opens `user`'s own files.
pub fn unlock_write(user: u32, code: &str) -> Result<()> {
    with_metadata(|| {
        skyward_vab::metadata_writable(true)?;
        let wrote = write_unlock(user, code);
        let back = skyward_vab::metadata_writable(false);
        wrote?;
        back
    })
}

fn write_unlock(user: u32, code: &str) -> Result<()> {
    fs::create_dir_all(FOLDER).with_context(|| format!("make {FOLDER}"))?;
    let mut file = File::create(UNLOCK_WRITING).with_context(|| format!("make {UNLOCK_WRITING}"))?;
    file.write_all(format!("{user}\n{code}\n").as_bytes()).with_context(|| format!("write {UNLOCK_WRITING}"))?;
    file.sync_all().with_context(|| format!("write {UNLOCK_WRITING}"))?;
    fs::rename(UNLOCK_WRITING, UNLOCK).with_context(|| format!("move {UNLOCK_WRITING} over {UNLOCK}"))?;
    File::open(FOLDER).and_then(|folder| folder.sync_all()).with_context(|| format!("write {FOLDER}"))
}

/// Forget what was kept: it did not open what it was entered for, or the
/// screen lock has been changed since.
pub fn unlock_forget() -> Result<()> {
    match fs::remove_file(UNLOCK) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("remove {UNLOCK}")),
    }
}
