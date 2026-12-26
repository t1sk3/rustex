//! Finds, downloads and removes the programs Ream works with.

#[macro_use]
extern crate ream_i18n;

mod agents;
pub mod dictionaries;
mod downloads;
pub mod fonts;
pub mod git;
pub mod languagetool;
pub mod lookup;
mod node;
pub mod self_update;
mod texlive;
pub mod updates;
mod versions;
pub mod zotero;

use std::{
    env::{self, consts},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek as _, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use sha2::{Digest as _, Sha256};
use ureq::tls::{RootCerts, TlsConfig};

pub use agents::{InstalledAgent, Launch, Offer, offers};
use downloads::{DOWNLOADS, Download};
pub use semver::Version;
pub use texlive::{Scheme, TexLive, with_path};
pub use versions::{PROJECT_FILE, Release, Versions};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// Part of Ream. Downloaded only for projects that need another version.
    Typst,
    Tectonic,
    /// Only for Tectonic. TeX Live brings its own.
    Biber,
    Tinymist,
    Texlab,
    Node,
    /// Installs agents that are made in Python.
    Uv,
}

impl Tool {
    /// Those that everyone may want to download.
    pub const ALL: [Self; 6] = [
        Self::Tinymist,
        Self::Texlab,
        Self::Tectonic,
        Self::Biber,
        Self::Node,
        Self::Uv,
    ];

    /// The name of its program.
    pub fn name(self) -> &'static str {
        match self {
            Self::Typst => "typst",
            Self::Tectonic => "tectonic",
            Self::Biber => "biber",
            Self::Tinymist => "tinymist",
            Self::Texlab => "texlab",
            Self::Node => "node",
            Self::Uv => "uv",
        }
    }

    /// The version that is built in or recommended.
    pub fn version(self) -> &'static str {
        match self {
            Self::Typst => "0.15.1",
            Self::Tectonic => "0.17.0",
            // Must fit the biblatex 3.17 that Tectonic downloads. Its own name
            // for this version is 2.17.
            Self::Biber => "2.17.0",
            // Must understand the Typst version that is built in.
            Self::Tinymist => "0.15.14",
            Self::Texlab => "5.26.0",
            Self::Node => "26.15.1",
            Self::Uv => "0.14.0",
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            Self::Typst => tr!("Part of Ream. A project can ask for another version"),
            Self::Tectonic => tr!("Builds LaTeX without a TeX installation"),
            Self::Biber => tr!("Bibliographies with biblatex, when Tectonic builds them"),
            Self::Tinymist => tr!("Completion and help for Typst"),
            Self::Texlab => tr!("Completion and help for LaTeX"),
            Self::Node => tr!("Runs some of the AI agents"),
            Self::Uv => tr!("Installs the AI agents that are made in Python"),
        }
    }

    /// The version that this Ream was tried with, or `None` if there is no
    /// build for this computer.
    pub fn recommended(self) -> Option<Release> {
        let download = self.download(consts::OS, consts::ARCH)?;
        Some(Release {
            tool: self,
            version: Version::parse(self.version()).ok()?,
            url: download.url.into(),
            size: download.size,
            sha256: Some(download.sha256.into()),
        })
    }

    fn download(self, os: &str, arch: &str) -> Option<&'static Download> {
        let find = |arch: &str| {
            DOWNLOADS
                .iter()
                .find(|it| it.tool == self && it.os == os && it.arch == arch)
        };
        // Windows on ARM runs programs for x86-64 through emulation, such as
        // Tectonic and Biber, which have no build of their own for it.
        find(arch).or_else(|| (os == "windows" && arch == "aarch64").then(|| find("x86_64"))?)
    }

    /// Whether this version can be used where no project asks for a certain one.
    pub fn suits(self, version: &Version) -> bool {
        // tinymist contains a Typst, which must be like the one in Ream.
        let Ok(typst) = Version::parse(Self::Typst.version()) else {
            return false;
        };
        self != Self::Tinymist || (version.major, version.minor) == (typst.major, typst.minor)
    }

    fn file_name(self) -> String {
        format!("{}{}", self.name(), consts::EXE_SUFFIX)
    }

    /// Where the program is in the folder of the tool.
    fn program(self) -> PathBuf {
        let name = self.file_name();
        if self == Self::Node && !cfg!(windows) {
            Path::new("bin").join(name)
        } else {
            name.into()
        }
    }
}

/// Lets another thread watch and stop an installation.
#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<State>);

#[derive(Debug, Default)]
struct State {
    bytes: AtomicU64,
    total: AtomicU64,
    /// Packages installed so far and in all, if it goes by packages.
    packages: Mutex<Option<(u64, u64)>>,
    cancelled: AtomicBool,
}

impl Progress {
    /// Bytes downloaded so far.
    pub fn bytes(&self) -> u64 {
        self.0.bytes.load(Ordering::Relaxed)
    }

    /// Bytes of the whole download, or 0 if unknown.
    pub fn total(&self) -> u64 {
        self.0.total.load(Ordering::Relaxed)
    }

    fn set_total(&self, total: u64) {
        self.0.bytes.store(0, Ordering::Relaxed);
        self.0.total.store(total, Ordering::Relaxed);
    }

    /// Packages installed so far and in all, while it goes by packages.
    pub fn packages(&self) -> Option<(u64, u64)> {
        *self
            .0
            .packages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn set_packages(&self, done: u64, total: u64) {
        let mut packages = self
            .0
            .packages
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *packages = Some((done, total));
    }

    fn reset(&self) {
        self.set_total(0);
        *self
            .0
            .packages
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }
}

/// The folder with downloaded programs, one subfolder per tool and version.
#[derive(Debug, Clone)]
pub struct Toolbox {
    root: PathBuf,
}

impl Toolbox {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// A downloaded program, or else one that is installed on the system.
    pub fn find(&self, tool: Tool) -> Option<PathBuf> {
        // Biber only works with one version of biblatex, and the one of the
        // system fits the TeX Live there.
        let on_system = || on_path(tool.name()).filter(|_| tool != Tool::Biber);
        self.downloaded(tool).or_else(on_system)
    }

    /// The newest one that suits this Ream.
    pub fn downloaded(&self, tool: Tool) -> Option<PathBuf> {
        let newest = self.versions(tool).into_iter().find(|it| tool.suits(it))?;
        self.version(tool, &newest)
    }

    /// The downloaded versions, newest first.
    pub fn versions(&self, tool: Tool) -> Vec<Version> {
        let folders = fs::read_dir(self.root.join(tool.name()));
        let mut versions: Vec<_> = folders
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|it| Version::parse(it.file_name().to_str()?).ok())
            .filter(|it| self.version(tool, it).is_some())
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        versions
    }

    /// The program of a certain version, if it was downloaded.
    pub fn version(&self, tool: Tool, version: &Version) -> Option<PathBuf> {
        let program = self.folder(tool, version).join(tool.program());
        program.is_file().then_some(program)
    }

    fn folder(&self, tool: Tool, version: &Version) -> PathBuf {
        self.root.join(tool.name()).join(version.to_string())
    }

    /// Downloads the recommended version and returns its program. Blocks until
    /// done.
    pub fn install(&self, tool: Tool, progress: &Progress) -> Result<PathBuf> {
        let release = tool
            .recommended()
            .with_context(|| format!("there is no {} build for this computer", tool.name()))?;
        self.install_release(&release, progress)
    }

    /// Downloads a certain version beside others, and returns its program.
    /// Blocks until done.
    pub fn install_release(&self, release: &Release, progress: &Progress) -> Result<PathBuf> {
        progress.set_total(release.size);
        let mut response = http().get(&release.url).call().context("downloading")?;
        self.install_from(&mut response.body_mut().as_reader(), release, progress)
    }

    fn install_from(
        &self,
        source: &mut dyn Read,
        release: &Release,
        progress: &Progress,
    ) -> Result<PathBuf> {
        let tool = release.tool;
        let target = self.folder(tool, &release.version);
        let parent = self.root.join(tool.name());
        fs::create_dir_all(&parent)?;
        // Same file system as the target, so that moving it is one step.
        let staging = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(&parent)?;
        let mut archive = tempfile::tempfile_in(staging.path())?;
        fetch(
            source,
            &mut archive,
            release.size,
            release.sha256.as_deref(),
            progress,
        )?;

        if tool == Tool::Node {
            let files = staging.path().join("files");
            unpack_all(&mut archive, &files)?;
            // Everything is in one folder with the name of the version.
            let folder = fs::read_dir(&files)?.next().context("an empty archive")??;
            replace(&folder.path(), &target)?;
            // Takes much space, and no project asks for an old one.
            for old in self.versions(tool) {
                if old != release.version {
                    fs::remove_dir_all(self.folder(tool, &old)).ok();
                }
            }
            return Ok(target.join(tool.program()));
        }

        let name = tool.file_name();
        let program = staging.path().join(&name);
        unpack(&mut archive, &release.url, &name, &program)?;
        drop(archive);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
            fs::set_permissions(staging.path(), fs::Permissions::from_mode(0o755))?;
        }
        replace(staging.path(), &target)?;
        Ok(target.join(name))
    }

    /// Removes the versions that only projects can use: all except the newest,
    /// or all of a tool that is part of Ream.
    pub fn remove_spare(&self, tool: Tool) -> io::Result<()> {
        for version in self.spare(tool) {
            fs::remove_dir_all(self.folder(tool, &version))?;
        }
        Ok(())
    }

    /// The versions that [`Self::remove_spare`] removes.
    pub fn spare(&self, tool: Tool) -> Vec<Version> {
        let mut versions = self.versions(tool);
        if tool != Tool::Typst
            && let Some(newest) = versions.iter().position(|it| tool.suits(it))
        {
            versions.remove(newest);
        }
        versions
    }

    /// Removes a downloaded tool. One that came with the system stays.
    pub fn remove(&self, tool: Tool) -> io::Result<()> {
        match fs::remove_dir_all(self.root.join(tool.name())) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Starts a download and returns its size, if known, and its content. Fails
/// with [`io::ErrorKind::NotFound`] if the server does not have it.
pub fn open_url(url: &str) -> io::Result<(Option<u64>, Box<dyn Read>)> {
    let response = http().get(url).call().map_err(|error| match error {
        ureq::Error::StatusCode(404) => io::ErrorKind::NotFound.into(),
        ureq::Error::Io(error) => error,
        error => io::Error::other(error),
    })?;
    let body = response.into_body();
    Ok((body.content_length(), Box::new(body.into_reader())))
}

fn http() -> ureq::Agent {
    #[expect(deprecated, reason = "the replacement needs a C toolchain to build")]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        // Also trusts what a company or school has added to the system.
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .https_only(true)
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            // A dead connection must end at some point, a slow one may not.
            .timeout_recv_body(Some(Duration::from_secs(60 * 60)))
            .build(),
    )
}

fn fetch(
    source: &mut dyn Read,
    archive: &mut File,
    max_size: u64,
    sha256: Option<&str>,
    progress: &Progress,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        ensure!(!progress.is_cancelled(), "cancelled");
        let count = source.read(&mut buffer).context("downloading")?;
        if count == 0 {
            break;
        }
        total += count as u64;
        ensure!(total <= max_size, "the download is larger than expected");
        hash.update(&buffer[..count]);
        archive.write_all(&buffer[..count])?;
        progress.0.bytes.store(total, Ordering::Relaxed);
    }
    let found: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        sha256.is_none_or(|expected| expected == found),
        "the download is damaged or was changed, so it was not installed"
    );
    archive.rewind()?;
    Ok(())
}

/// Moves `new` to `target`.
fn replace(new: &Path, target: &Path) -> io::Result<()> {
    if target.exists() {
        fs::remove_dir_all(target)?;
    }
    fs::rename(new, target)
}

/// Unpacks a whole archive, whose kind shows in its first bytes. The libraries
/// refuse paths that lead out of `folder`. Returns whether it is an archive.
fn unpack_all(archive: &mut File, folder: &Path) -> Result<bool> {
    let mut start = Vec::new();
    archive.rewind()?;
    (&mut *archive).take(4).read_to_end(&mut start)?;
    archive.rewind()?;
    if start.starts_with(b"PK") {
        zip::ZipArchive::new(archive)?.extract(folder)?;
    } else if start.starts_with(&[0x1f, 0x8b]) {
        tar::Archive::new(flate2::read::GzDecoder::new(archive)).unpack(folder)?;
    } else if start.starts_with(b"BZh") {
        tar::Archive::new(bzip2::read::BzDecoder::new(archive)).unpack(folder)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

/// Takes the one file called `name` out of an archive. Paths inside the archive
/// are never used.
fn unpack(archive: &mut File, url: &str, name: &str, target: &Path) -> Result<()> {
    if url.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(archive)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.is_file() && entry.name()?.rsplit(['/', '\\']).next() == Some(name) {
                io::copy(&mut entry, &mut File::create(target)?)?;
                return Ok(());
            }
        }
    } else {
        let archive: Box<dyn Read> = if url.ends_with(".xz") {
            Box::new(lzma_rust2::XzReader::new(archive, true))
        } else {
            Box::new(flate2::read::GzDecoder::new(archive))
        };
        let mut archive = tar::Archive::new(archive);
        for entry in archive.entries()? {
            let mut entry = entry?;
            let is_file = entry.header().entry_type().is_file();
            if is_file && entry.path()?.file_name() == Some(OsStr::new(name)) {
                io::copy(&mut entry, &mut File::create(target)?)?;
                return Ok(());
            }
        }
    }
    bail!("the download does not contain {name}")
}

/// A command that opens no console window on Windows. Ream has no console
/// itself, so Windows would open one for each program it starts.
pub fn hidden(program: impl AsRef<OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = {
        let mut command = command;
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        command
    };
    command
}

/// Finds an installed program by its name without an ending.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let name = format!("{name}{}", consts::EXE_SUFFIX);
    // Where Homebrew puts programs. Those started from the Dock do not know it.
    let more = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    let more = more.into_iter().filter(|_| cfg!(target_os = "macos"));
    env::split_paths(&env::var_os("PATH")?)
        .chain(more)
        // A relative entry could start a program from the project.
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&name))
        .find(|program| program.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn hidden_programs_have_no_console_window() {
        use base64::Engine as _;

        let ask = "$it = Add-Type -PassThru -Name Asked -MemberDefinition \
            '[DllImport(\"kernel32.dll\")] public static extern IntPtr GetConsoleWindow();'; \
            $it::GetConsoleWindow().ToInt64()";
        let encoded: Vec<u8> = ask.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let output = hidden("powershell")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
            .arg(base64::prelude::BASE64_STANDARD.encode(encoded))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
    }

    fn tar_gz(path: &str, content: &[u8]) -> Vec<u8> {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        archive.append_data(&mut header, path, content).unwrap();
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn zipped(path: &str, content: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        archive
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(content).unwrap();
        archive.finish().unwrap().into_inner()
    }

    fn describe(bytes: &[u8], url: &str, version: &str) -> Release {
        let hash: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Release {
            tool: Tool::Texlab,
            version: Version::parse(version).unwrap(),
            url: url.into(),
            size: bytes.len() as u64,
            sha256: Some(hash),
        }
    }

    #[test]
    fn installs_versions_and_removes_them() {
        let root = tempfile::tempdir().unwrap();
        let toolbox = Toolbox::new(root.path().into());
        let path = format!("some folder/{}", Tool::Texlab.file_name());
        for (bytes, url, version) in [
            (tar_gz(&path, b"one"), "a.tar.gz", "9.0.0"),
            (tar_gz(&path, b"one"), "a.tar.gz", "10.0.0"),
            (zipped(&path, b"two"), "a.zip", "10.0.0"),
        ] {
            let progress = Progress::default();
            let download = describe(&bytes, url, version);
            let program = toolbox
                .install_from(&mut &*bytes, &download, &progress)
                .unwrap();
            let expected: &[u8] = if url == "a.zip" { b"two" } else { b"one" };
            assert_eq!(fs::read(&program).unwrap(), expected);
            assert_eq!(toolbox.find(Tool::Texlab), Some(program));
            assert_eq!(progress.bytes(), download.size);
        }
        // No temporary files are left.
        let tools = root.path().join("texlab");
        assert_eq!(fs::read_dir(tools).unwrap().count(), 2);
        let version = |text| Version::parse(text).unwrap();
        let all = [version("10.0.0"), version("9.0.0")];
        assert_eq!(toolbox.versions(Tool::Texlab), all);
        assert!(toolbox.version(Tool::Texlab, &all[1]).is_some());
        assert_eq!(toolbox.spare(Tool::Texlab), all[1..]);
        toolbox.remove_spare(Tool::Texlab).unwrap();
        assert_eq!(toolbox.versions(Tool::Texlab), all[..1]);
        toolbox.remove(Tool::Texlab).unwrap();
        toolbox.remove(Tool::Texlab).unwrap();
        assert_eq!(toolbox.downloaded(Tool::Texlab), None);
    }

    #[test]
    fn refuses_changed_oversized_and_cancelled_downloads() {
        let root = tempfile::tempdir().unwrap();
        let toolbox = Toolbox::new(root.path().into());
        let good = tar_gz(&Tool::Texlab.file_name(), b"program");
        let download = describe(&good, "a.tar.gz", "1.0.0");
        let install = |mut bytes: &[u8], progress: &Progress| {
            toolbox
                .install_from(&mut bytes, &download, progress)
                .unwrap_err()
                .to_string()
        };
        let mut changed = good.clone();
        changed[12] ^= 1;
        assert!(install(&changed, &Progress::default()).contains("changed"));
        assert!(install(&good[1..], &Progress::default()).contains("changed"));
        let longer = [good.as_slice(), b"x"].concat();
        assert!(install(&longer, &Progress::default()).contains("larger"));
        let cancelled = Progress::default();
        cancelled.cancel();
        assert_eq!(install(&good, &cancelled), "cancelled");
        assert_eq!(toolbox.downloaded(Tool::Texlab), None);
        assert_eq!(fs::read_dir(root.path().join("texlab")).unwrap().count(), 0);
    }

    #[test]
    fn every_supported_computer_gets_every_tool() {
        for os in ["linux", "macos", "windows"] {
            for tool in Tool::ALL {
                let find = |arch| {
                    DOWNLOADS
                        .iter()
                        .find(|it| (it.tool, it.os, it.arch) == (tool, os, arch))
                };
                let download = find("x86_64").unwrap();
                let version = match tool {
                    Tool::Biber => "/2.17/",
                    _ => tool.version(),
                };
                assert!(download.url.contains(version), "{}", download.url);
                // Not everything is built for ARM. Windows on ARM gets the
                // program for x86-64 then.
                let is_missing = matches!((tool, os), (Tool::Biber, "linux"));
                assert_eq!(tool.download(os, "aarch64").is_none(), is_missing);
                if let Some(download) = tool.download(os, "aarch64") {
                    assert!(download.url.contains(version), "{}", download.url);
                }
                let emulated = matches!((tool, os), (Tool::Tectonic | Tool::Biber, "windows"));
                assert_eq!(find("aarch64").is_none(), emulated || is_missing);
            }
        }
    }
}
