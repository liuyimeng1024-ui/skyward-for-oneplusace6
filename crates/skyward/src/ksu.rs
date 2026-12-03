//! Installing a KernelSU module from a zip, on a thread of its own.
//!
//! A module's zip is not an update package: it holds a `module.prop` naming
//! it, the files it puts under `/data/adb/modules/<id>`, and usually a
//! `customize.sh` that sets permissions and unpacks what it carries. The zip
//! also carries the installer KernelSU runs, `update-binary`, which defines
//! the shell functions `customize.sh` calls — `ui_print`, `abort`,
//! `set_perm` — and copies the module into place.
//!
//! So the installer is run, rather than its steps rewritten here: a module
//! that unpacks an archive into its own folder, or sets a permission its own
//! way, is installed as its author meant. Where a zip carries no installer,
//! its files are copied into place, which is what such a module would have
//! had done.
//!
//! What it prints is sent to the page a line at a time, so the screen shows
//! the install as it goes rather than after it is over.

use anyhow::{Context, Result, bail};
use skyward_sys::worker::{self, Teller};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where KernelSU keeps the modules it loads, one folder each.
const MODULES: &str = "/data/adb/modules";
/// Where a module is unpacked while it is installed.
const WORK: &str = "/tmp/ksu-work";
/// The installer a module's zip carries, which knows where to put it.
const UPDATE_BINARY: &str = "META-INF/com/google/android/update-binary";
/// The shell the installer is run with: the zip's own shebang names a path
/// a recovery may not have.
const SHELL: &str = "/system/bin/sh";

/// What installing a module came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The folder it takes under [`MODULES`], which is its id.
    pub id: String,
    pub name: String,
    pub version: String,
}

/// What the page asks of the thread.
pub enum Job {
    Install(PathBuf),
}

/// What the thread tells the page.
pub enum Report {
    /// A line the install has to show.
    Print(String),
    /// The install is over: the module that went in, or why none did.
    Done(Box<Result<Installed, String>>),
}

pub struct Worker {
    inbox: Teller<Job>,
    worker: worker::Worker<Report>,
}

impl Worker {
    pub fn start() -> Result<Worker> {
        let (inbox, asked) = worker::telling().context("make the module installer's inbox")?;
        let worker = worker::Worker::start("ksu", move |tell| {
            loop {
                let mut fds = [libc::pollfd { fd: asked.fd(), events: libc::POLLIN, revents: 0 }];
                if unsafe { libc::poll(fds.as_mut_ptr(), 1, -1) } < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                for job in asked.take() {
                    match job {
                        Job::Install(zip) => {
                            let done = install(&zip, &tell);
                            tell.tell(Report::Done(Box::new(done.map_err(|e| format!("{e:#}")))));
                        }
                    }
                }
            }
        })?;
        Ok(Worker { inbox, worker })
    }

    pub fn install(&self, zip: PathBuf) {
        self.inbox.tell(Job::Install(zip));
    }

    pub fn told(&self) -> Vec<Report> {
        self.worker.events()
    }

    pub fn fd(&self) -> RawFd {
        self.worker.fd()
    }
}

/// Install the module `zip` holds, telling `tell` what the install says.
fn install(zip: &Path, tell: &Teller<Report>) -> Result<Installed> {
    let say = |line: &str| {
        let _ = skyward_sys::kmsg(&format!("ksu: {line}"));
        tell.tell(Report::Print(line.to_string()));
    };
    let work = Path::new(WORK);
    let _ = fs::remove_dir_all(work);
    fs::create_dir_all(work).with_context(|| format!("make {}", work.display()))?;
    say(&format!("unpacking {}", zip.display()));
    unpack(zip, work)?;
    let prop = fs::read_to_string(work.join("module.prop")).context("the zip carries no module.prop, so it is not a module")?;
    let named = Named::of(&prop);
    if named.id.is_empty() {
        bail!("the module's module.prop names no id");
    }
    say(&format!("module {} {}", named.id, named.version));
    // The installer copies the module itself; a zip without one has its files
    // put where KernelSU looks for them.
    let installer = work.join(UPDATE_BINARY);
    if installer.is_file() {
        run_installer(&installer, zip, work, &say)?;
    } else {
        say("the zip carries no installer, so its files are copied into place");
        place(work, &named.id)?;
    }
    let at = Path::new(MODULES).join(&named.id);
    if !at.is_dir() {
        bail!("the module {} did not appear at {}", named.id, at.display());
    }
    // A module installed over an older one keeps the markers the old one
    // carried, which would leave it turned off or taken away at the next
    // start: an install is the module as its author shipped it.
    for marker in ["disable", "remove"] {
        let _ = fs::remove_file(at.join(marker));
    }
    let _ = fs::remove_dir_all(work);
    say(&format!("{} is installed at {}", named.id, at.display()));
    Ok(named.into())
}

/// What a module's `module.prop` says of it.
struct Named {
    id: String,
    name: String,
    version: String,
}

impl Named {
    fn of(prop: &str) -> Named {
        let mut named = Named { id: String::new(), name: String::new(), version: String::new() };
        for line in prop.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim().to_string();
            match key.trim() {
                "id" => named.id = value,
                "name" => named.name = value,
                "version" => named.version = value,
                _ => {}
            }
        }
        if named.name.is_empty() {
            named.name = named.id.clone();
        }
        named
    }
}

impl From<Named> for Installed {
    fn from(named: Named) -> Installed {
        Installed { id: named.id, name: named.name, version: named.version }
    }
}

/// Every entry of `zip` under `into`, keeping the folders it names.
fn unpack(zip: &Path, into: &Path) -> Result<()> {
    let file = fs::File::open(zip).with_context(|| format!("open {}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).with_context(|| format!("read {} as a zip", zip.display()))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(name) = entry.enclosed_name() else { continue };
        let to = into.join(&name);
        if entry.is_dir() {
            fs::create_dir_all(&to).with_context(|| format!("make {}", to.display()))?;
            continue;
        }
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder).with_context(|| format!("make {}", folder.display()))?;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes)?;
        fs::write(&to, &bytes).with_context(|| format!("write {}", to.display()))?;
        // A zip keeps whether an entry was executable, and the installer is.
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&to, fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

/// Run the zip's own installer, which copies the module where KernelSU reads
/// it. Its words go to the page a line at a time, so the install shows as it
/// goes.
fn run_installer(installer: &Path, zip: &Path, work: &Path, say: &dyn Fn(&str)) -> Result<()> {
    // The shell runs the installer as `$0` with the zip as `$1`, so a path
    // with a space in it is handed over whole; `2>&1` puts what the
    // installer writes to its errors on the same pipe as the rest.
    let mut child = Command::new(SHELL)
        .arg("-c")
        .arg("exec \"$0\" 3 1 \"$1\" 2>&1")
        .arg(installer)
        .arg(zip)
        .current_dir(work)
        .env("TMPDIR", work)
        .env("ZIPFILE", zip)
        .env("MODULES", MODULES)
        // KernelSU's own installer reads these to know where it is.
        .env("KSU", "true")
        .env("KSU_VER", "recovery")
        .env("OUTFD", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {}", installer.display()))?;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => say(&line),
                Err(e) => {
                    say(&format!("the installer's words stopped: {e}"));
                    break;
                }
            }
        }
    }
    let ended = child.wait().with_context(|| format!("wait for {}", installer.display()))?;
    if !ended.success() {
        bail!("the module's installer ended with {ended}");
    }
    Ok(())
}

/// Put the files of `work` where KernelSU reads a module, for a zip whose
/// installer is missing: everything but the folder the installer would have
/// been in, which is the zip's own.
fn place(work: &Path, id: &str) -> Result<()> {
    let at = Path::new(MODULES).join(id);
    let _ = fs::remove_dir_all(&at);
    fs::create_dir_all(&at).with_context(|| format!("make {}", at.display()))?;
    copy_into(work, &at, Some("META-INF"))
}

/// Copy what `from` holds into `to`, leaving out the entry named `skip`.
fn copy_into(from: &Path, to: &Path, skip: Option<&str>) -> Result<()> {
    for entry in fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if skip.is_some_and(|skip| name == skip) {
            continue;
        }
        let path = entry.path();
        let target = to.join(&name);
        let meta = entry.metadata()?;
        if meta.is_dir() {
            fs::create_dir_all(&target).with_context(|| format!("make {}", target.display()))?;
            copy_into(&path, &target, None)?;
        } else {
            fs::copy(&path, &target).with_context(|| format!("copy {} to {}", path.display(), target.display()))?;
        }
    }
    Ok(())
}
