//! Updates: finds a newer release, checks who signed it, and swaps the program file.
//!
//! Each release carries `rusttask.exe` and `rusttask.exe.minisig`. The signature file is small and
//! its signed comment names the version, so it doubles as the "is there something new?" answer.
use crate::sys::wide;
use minisign_verify::{PublicKey, Signature};
use std::{
    ffi::{OsString, c_void},
    fmt, fs, io,
    io::Write,
    path::{Path, PathBuf},
    ptr,
    str::FromStr,
};
use windows_sys::Win32::Networking::WinHttp::*;

const RELEASES: &str = "https://github.com/TheGeeKing/rusttask/releases";
/// The key releases are signed with. Installed copies trust no other.
const KEY: &str = include_str!("../minisign.pub");
const PRODUCT: &str = "rusttask";

const SIGNATURE_LIMIT: usize = 16 << 10;
const PROGRAM_LIMIT: usize = 64 << 20;
const TIMEOUT_MS: i32 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// The version of this very program.
    pub fn current() -> Self {
        env!("CARGO_PKG_VERSION")
            .parse()
            .expect("the version in Cargo.toml is x.y.z")
    }
}

impl FromStr for Version {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        let mut parts = s.split('.').map(|p| p.parse().ok());
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => Ok(Self(a, b, c)),
            _ => Err(Error::Malformed),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug)]
pub enum Error {
    Network(io::Error),
    /// The server answered with something other than 200.
    Status(u32),
    TooLarge,
    /// The signature file or the key isn't what it should be.
    Malformed,
    /// The program is not the one that was signed, or someone else signed it.
    Untrusted,
    Install(io::Error),
    /// The new program could not be put in place, nor the old one put back from this path.
    Stranded(PathBuf),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Network(e) => write!(f, "no connection to the download server ({e})"),
            Self::Status(404) => write!(f, "no release was found"),
            Self::Status(code) => write!(f, "the download server answered {code}"),
            Self::TooLarge => write!(f, "the download is larger than expected"),
            Self::Malformed => write!(f, "the release has no valid signature file"),
            Self::Untrusted => write!(f, "the signature doesn't match, so it was not installed"),
            Self::Install(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                write!(f, "no permission to replace the program file")
            }
            Self::Install(e) => write!(f, "the program file couldn't be replaced ({e})"),
            Self::Stranded(old) => write!(
                f,
                "the program file couldn't be put back, rename {} yourself",
                old.display()
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Network(e) | Self::Install(e) => Some(e),
            _ => None,
        }
    }
}

/// Where releases come from and who must have signed them.
pub struct Source {
    base: String,
    key: PublicKey,
}

impl Source {
    /// The official releases. `None` when this build can't be replaced by one of them.
    pub fn official() -> Option<Self> {
        #[cfg(debug_assertions)]
        if let (Ok(base), Ok(key)) = (
            std::env::var("RUSTTASK_TEST_RELEASES"),
            std::env::var("RUSTTASK_TEST_KEY"),
        ) {
            return Self::new(&base, &key).ok();
        }
        // Releases are x64 only, and a debug build should not turn into a release.
        if cfg!(debug_assertions) || !cfg!(target_arch = "x86_64") {
            return None;
        }
        Self::new(RELEASES, KEY).ok()
    }

    /// # Errors
    /// [`Error::Malformed`] when `key` is not a minisign public key file.
    pub fn new(base: &str, key: &str) -> Result<Self, Error> {
        Ok(Self {
            base: base.to_string(),
            key: PublicKey::decode(key).map_err(|_| Error::Malformed)?,
        })
    }

    /// Downloads the latest release if it is newer than `current`, and checks its signature.
    ///
    /// # Errors
    /// Fails when the download does, or when the release isn't signed with the right key.
    pub fn newer_than(&self, current: Version) -> Result<Option<Update>, Error> {
        let url = format!("{}/latest/download/{PRODUCT}.exe.minisig", self.base);
        let text =
            String::from_utf8(fetch(&url, SIGNATURE_LIMIT)?).map_err(|_| Error::Malformed)?;
        let signature = Signature::decode(&text).map_err(|_| Error::Malformed)?;
        // Not proven yet: the check below covers this comment as well as the program.
        let version: Version = signature
            .trusted_comment()
            .strip_prefix(PRODUCT)
            .and_then(|v| v.strip_prefix(' '))
            .ok_or(Error::Malformed)?
            .parse()?;
        if version <= current {
            return Ok(None);
        }
        let url = format!("{}/download/v{version}/{PRODUCT}.exe", self.base);
        let program = fetch(&url, PROGRAM_LIMIT)?;
        self.key
            .verify(&program, &signature, false)
            .map_err(|_| Error::Untrusted)?;
        Ok(Some(Update { version, program }))
    }
}

/// A newer release whose signature was checked.
pub struct Update {
    version: Version,
    program: Vec<u8>,
}

impl Update {
    pub fn version(&self) -> Version {
        self.version
    }

    /// Puts the new program in the place of `exe`, which may be running: Windows lets a running
    /// program be renamed, not overwritten. The old one stays beside it until [`clean_up`].
    ///
    /// # Errors
    /// [`Error::Install`] when a file can't be written or renamed; `exe` is then still the old one.
    /// [`Error::Stranded`] when even that failed; both programs are then kept beside `exe`.
    pub fn install(&self, exe: &Path) -> Result<(), Error> {
        let (new, old) = (beside(exe, ".new"), beside(exe, ".old"));
        let give_up = |e| {
            let _ = fs::remove_file(&new);
            Error::Install(e)
        };
        write_through(&new, &self.program).map_err(give_up)?;
        fs::rename(exe, &old).map_err(give_up)?;
        if let Err(e) = fs::rename(&new, exe) {
            return Err(match fs::rename(&old, exe) {
                Ok(()) => give_up(e),
                Err(_) => Error::Stranded(old),
            });
        }
        Ok(())
    }
}

/// Removes what [`Update::install`] left behind. True when there was something and it is gone.
pub fn clean_up(exe: &Path) -> bool {
    fs::remove_file(beside(exe, ".old")).is_ok()
}

/// Whether an earlier update is in place while a copy of the old program still runs.
pub fn is_unfinished(exe: &Path) -> bool {
    beside(exe, ".old").exists()
}

fn beside(exe: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(exe);
    name.push(ending);
    name.into()
}

fn write_through(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    // The rename must not reach the disk before the contents do.
    file.sync_all()
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, Error> {
        if raw.is_null() {
            Err(network_error())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a live WinHTTP handle that only this value owns.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn network_error() -> Error {
    Error::Network(io::Error::last_os_error())
}

fn ok(result: windows_sys::core::BOOL) -> Result<(), Error> {
    if result == 0 {
        Err(network_error())
    } else {
        Ok(())
    }
}

/// Downloads one file with Windows' own HTTP client, its proxy settings and its certificates.
fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, Error> {
    let (scheme, rest) = url.split_once("://").ok_or(Error::Malformed)?;
    let (host, path) = rest.split_once('/').ok_or(Error::Malformed)?;
    let secure = scheme == "https";
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| Error::Malformed)?),
        None => (host, if secure { 443 } else { 80 }),
    };
    let agent = wide(concat!("RustTask/", env!("CARGO_PKG_VERSION")));
    let (host, path) = (wide(host), wide(&format!("/{path}")));
    // SAFETY: NUL-terminated strings and buffers of the sizes given, all outliving the calls. The
    // handles are dropped in reverse order, children first. WinHTTP follows redirects on its own,
    // but never from HTTPS to HTTP.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        ok(WinHttpSetTimeouts(
            session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS,
        ))?;
        let server = Handle::new(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            server.0,
            wide("GET").as_ptr(),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            if secure { WINHTTP_FLAG_SECURE } else { 0 },
        ))?;
        ok(WinHttpSendRequest(
            request.0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            0,
            0,
        ))?;
        ok(WinHttpReceiveResponse(request.0, ptr::null_mut()))?;
        let (mut status, mut size) = (0u32, 4u32);
        ok(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&raw mut status).cast(),
            &mut size,
            ptr::null_mut(),
        ))?;
        if status != 200 {
            return Err(Error::Status(status));
        }
        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 << 10];
        loop {
            let mut read = 0;
            ok(WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            ))?;
            if read == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > limit {
                return Err(Error::TooLarge);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_and_reject_anything_else() {
        let v = |s: &str| s.parse::<Version>();
        assert!(v("0.10.0").unwrap() > v("0.9.9").unwrap());
        assert!(v("1.0.0").unwrap() > v("0.99.99").unwrap());
        assert_eq!(v("1.2.3").unwrap().to_string(), "1.2.3");
        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "v1.2.3",
            "1.2.3-rc1",
            "1.2.3/../x",
        ] {
            assert!(v(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_built_in_key_is_usable() {
        assert!(Source::new(RELEASES, KEY).is_ok());
    }

    #[test]
    fn own_version_is_readable() {
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
