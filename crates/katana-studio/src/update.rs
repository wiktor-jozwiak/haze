//! Daily release check and user-initiated installation from GitHub.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Manual download if the installed copy cannot be replaced.
pub const PAGE: &str = "https://github.com/wiktor-jozwiak/haze/releases/latest";
const API: &str = "https://api.github.com/repos/wiktor-jozwiak/haze/releases/latest";
/// Present: the check is off.
const OFF: &str = "update.off";
/// `<day> <version>` of the last reply.
const LAST: &str = "update.last";

pub fn enabled(root: &Path) -> bool {
    !root.join(OFF).exists()
}

pub fn set(root: &Path, on: bool) {
    let _ = if on {
        std::fs::remove_file(root.join(OFF))
    } else {
        std::fs::write(root.join(OFF), "")
    };
}

/// `v1.2.3` or `1.2.3`; anything else (a pre-release included) is `None`.
fn parse(v: &str) -> Option<[u32; 3]> {
    let mut it = v
        .strip_prefix('v')
        .unwrap_or(v)
        .split('.')
        .map(|x| x.parse().ok());
    let r = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(r)
}

/// `latest` as `1.2.3`, if it is newer than this build.
fn newer(latest: &str) -> Option<String> {
    let l = parse(latest)?;
    (l > parse(env!("CARGO_PKG_VERSION"))?).then(|| format!("{}.{}.{}", l[0], l[1], l[2]))
}

/// Calls `found` with a newer version: at once if today's answer is cached, else from the thread.
pub fn check(root: &Path, found: impl FnOnce(String) + Send + 'static) {
    if !enabled(root) {
        return;
    }
    let day = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    let last = root.join(LAST);
    let cached = std::fs::read_to_string(&last).unwrap_or_default();
    if let Some((d, v)) = cached.trim().split_once(' ') {
        if d.parse() == Ok(day) {
            if let Some(v) = newer(v) {
                found(v);
            }
            return;
        }
    }
    let url = std::env::var("HAZE_UPDATE_URL").unwrap_or_else(|_| API.into());
    std::thread::spawn(move || {
        let reply = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("Haze/", env!("CARGO_PKG_VERSION")))
            .build()
            .get(&url)
            .call()
            .ok()
            .and_then(|r| r.into_string().ok());
        let tag = reply
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|j| j["tag_name"].as_str().map(String::from));
        let Some(tag) = tag.filter(|t| parse(t).is_some()) else {
            return;
        };
        let _ = std::fs::write(last, format!("{day} {tag}"));
        if let Some(v) = newer(&tag) {
            found(v);
        }
    });
}

const RELEASES: &str = "https://github.com/wiktor-jozwiak/haze/releases/download";
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

pub fn install(version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let version = newer(version).ok_or("Invalid update version")?;
    let package = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "haze-linux-x86_64.tar.gz",
        // an ASIO build updates to an ASIO build
        ("windows", "x86_64") if haze_dsp::asio::AVAILABLE => "haze-windows-x86_64-asio.zip",
        ("windows", "x86_64") => "haze-windows-x86_64.zip",
        ("macos", "aarch64" | "x86_64") => "haze-macos-universal.zip",
        _ => return Err("No installable release for this platform".into()),
    };

    let exe = fs::canonicalize(std::env::current_exe()?)?;
    let target = install_target(&exe)?;
    let parent = target
        .parent()
        .ok_or("Cannot locate the installation folder")?;
    let work = tempfile::Builder::new()
        .prefix(".haze-update-")
        .tempdir_in(parent)?;
    let archive = work.path().join(package);

    let base = format!("{RELEASES}/v{version}");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(300))
        .user_agent(concat!("Haze/", env!("CARGO_PKG_VERSION")))
        .build();
    let mut checksums = String::new();
    agent
        .get(&format!("{base}/SHA256SUMS"))
        .call()?
        .into_reader()
        .take(8192)
        .read_to_string(&mut checksums)?;
    let expected = package_checksum(&checksums, package)
        .ok_or("The release is missing a valid package checksum")?;

    let mut reader = agent
        .get(&format!("{base}/{package}"))
        .call()?
        .into_reader()
        .take(MAX_ARCHIVE_BYTES + 1);
    let bytes = io::copy(&mut reader, &mut File::create(&archive)?)?;
    if bytes == 0 || bytes > MAX_ARCHIVE_BYTES {
        return Err("Invalid update package size".into());
    }
    verify_checksum(&archive, expected)?;

    let staged = extract(&archive, work.path())?;
    // Serialize the replacement across Haze processes that share this installation.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".haze-update.lock"))?;
    lock.try_lock()
        .map_err(|e| format!("Cannot lock the installation: {e}"))?;
    replace(&staged, target)?;
    Ok(())
}

fn verify_checksum(archive: &Path, expected: &str) -> io::Result<()> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(archive)?, &mut hash)?;
    if !expected.eq_ignore_ascii_case(&format!("{:x}", hash.finalize())) {
        return Err(io::Error::other("Update package checksum does not match"));
    }
    Ok(())
}

fn package_checksum<'a>(checksums: &'a str, package: &str) -> Option<&'a str> {
    checksums.lines().find_map(|line| {
        let (hash, name) = line.split_once("  ")?;
        (name == package && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(hash)
    })
}

#[cfg(not(target_os = "macos"))]
fn install_target(exe: &Path) -> io::Result<&Path> {
    Ok(exe)
}

#[cfg(target_os = "macos")]
fn install_target(exe: &Path) -> io::Result<&Path> {
    exe.ancestors()
        .nth(3)
        .filter(|bundle| {
            bundle.extension().is_some_and(|ext| ext == "app")
                && exe
                    .strip_prefix(bundle)
                    .is_ok_and(|path| path == Path::new("Contents/MacOS/haze"))
        })
        .ok_or_else(|| io::Error::other("Install Haze.app to update from within Haze"))
}

fn extract(archive: &Path, work: &Path) -> io::Result<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let (mut command, staged) = {
        let mut command = Command::new("/usr/bin/ditto");
        command.args(["-x", "-k"]).arg(archive).arg(work);
        (command, work.join("haze-macos-universal/Haze.app"))
    };

    #[cfg(not(target_os = "macos"))]
    let (mut command, staged) = {
        #[cfg(windows)]
        let (program, entry) = (
            windows_tar()?,
            if haze_dsp::asio::AVAILABLE {
                "haze-windows-x86_64-asio/haze.exe"
            } else {
                "haze-windows-x86_64/haze.exe"
            },
        );
        #[cfg(not(windows))]
        let (program, entry) = ("tar", "haze-linux-x86_64/haze");
        let staged = work.join(if cfg!(windows) { "haze.exe" } else { "haze" });
        let mut command = Command::new(program);
        command
            .arg("-xOf")
            .arg(archive)
            .arg(entry)
            .stdout(Stdio::from(File::create(&staged)?));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        (command, staged)
    };

    let status = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    #[cfg(target_os = "macos")]
    let binary = staged.join("Contents/MacOS/haze");
    #[cfg(not(target_os = "macos"))]
    let binary = &staged;
    if !status.success() || !fs::metadata(binary).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err(io::Error::other(
            "Cannot extract Haze from the update package",
        ));
    }
    Ok(staged)
}

#[cfg(windows)]
fn windows_tar() -> io::Result<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = [0; 260];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::other(
            "Cannot locate the Windows system directory",
        ));
    }
    Ok(Path::new(&OsString::from_wide(&buffer[..len])).join("tar.exe"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn replace(staged: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(staged, target)
}

#[cfg(target_os = "macos")]
fn replace(staged: &Path, target: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let staged = CString::new(staged.as_os_str().as_bytes())?;
    let target = CString::new(target.as_os_str().as_bytes())?;
    // Swap the complete bundles atomically, preserving the app signature.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            staged.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn replace(staged: &Path, target: &Path) -> io::Result<()> {
    // Windows lets us rename a running executable, but may keep it locked against deletion.
    let backup = target.with_extension("exe.haze-update-backup");
    match fs::remove_file(&backup) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::rename(target, &backup)?;
    if let Err(error) = fs::rename(staged, target) {
        fs::rename(&backup, target).map_err(|restore| {
            io::Error::other(format!(
                "{error}. Could not restore {}: {restore}",
                backup.display()
            ))
        })?;
        return Err(error);
    }
    let _ = fs::remove_file(backup);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_required_for_the_selected_package() {
        let work = tempfile::tempdir().unwrap();
        let package = "haze-linux-x86_64.tar.gz";
        let archive = work.path().join(package);
        let bytes = b"release archive";
        fs::write(&archive, bytes).unwrap();
        let hash = format!("{:x}", Sha256::digest(bytes));
        let manifest = format!("{hash}  other.zip\n{hash}  {package}\n");

        assert_eq!(package_checksum(&manifest, "missing.zip"), None);
        assert_eq!(
            package_checksum(&format!("invalid  {package}"), package),
            None
        );
        let expected = package_checksum(&manifest, package).unwrap();
        verify_checksum(&archive, expected).unwrap();
        fs::write(&archive, b"wrong bytes").unwrap();
        assert!(verify_checksum(&archive, expected).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replaces_linux_executable_from_release_layout() {
        use std::os::unix::fs::PermissionsExt;

        let work = tempfile::tempdir().unwrap();
        let root = work.path();
        let package = root.join("haze-linux-x86_64");
        fs::create_dir(&package).unwrap();
        fs::write(package.join("haze"), b"new executable").unwrap();
        let target = root.join("haze");
        fs::write(&target, b"old executable").unwrap();
        let previous = File::open(&target).unwrap();
        let archive = root.join("haze-linux-x86_64.tar.gz");
        assert!(Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(root)
            .arg("haze-linux-x86_64")
            .status()
            .unwrap()
            .success());

        let staging = tempfile::tempdir_in(root).unwrap();
        let staged = extract(&archive, staging.path()).unwrap();
        replace(&staged, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new executable");
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let mut old = String::new();
        (&previous).read_to_string(&mut old).unwrap();
        assert_eq!(old, "old executable");
    }

    #[test]
    fn only_a_higher_release_counts() {
        assert_eq!(newer("v99.0.0").as_deref(), Some("99.0.0"));
        assert_eq!(newer(env!("CARGO_PKG_VERSION")), None);
        assert_eq!(newer("v0.3.0"), None);
        assert_eq!(newer("v99.0.0-rc1"), None);
        assert_eq!(newer("nightly"), None);
        assert!(parse("0.10.0") > parse("0.9.9"));
    }
}
