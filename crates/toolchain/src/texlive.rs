//! A TeX Live of our own: in one folder, without administrator rights, and
//! without touching one that came with the system.

use std::{
    collections::VecDeque,
    env::consts,
    fs::{self, File},
    io::{self, BufRead as _, BufReader, Read as _},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA512, RsaPublicKeyComponents};
use sha2::{Digest as _, Sha512};

use crate::{Progress, Toolbox, fetch, http, on_path, unpack_all};

const SOURCE: &str = "https://mirror.ctan.org/systems/texlive/tlnet/";

/// How the names of temporary folders begin.
const STAGING: &str = ".texlive-";

/// The modulus of the key that signs TeX Live,
/// `D8F2 F860 57A8 57E4 2A88 106A 4CE1 877E 1943 8C70`.
const SIGNING_KEY: &str = include_str!("texlive/signing-key.hex");

/// How much of TeX Live to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scheme {
    Small,
    Medium,
    Full,
}

impl Scheme {
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Full];

    pub fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Full => "full",
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            Self::Small => tr!("For most texts; other packages can be added"),
            Self::Medium => tr!("More packages, fonts and languages"),
            Self::Full => tr!("Every package there is"),
        }
    }

    /// About how many megabytes to download, and how many it takes on the
    /// disk. Without documentation and sources, measured in December 2026.
    pub fn megabytes(self) -> (u32, u32) {
        match self {
            Self::Small => (250, 800),
            Self::Medium => (500, 1400),
            Self::Full => (1800, 5100),
        }
    }
}

/// An installed TeX Live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TexLive {
    pub scheme: Scheme,
    /// The folder with its programs.
    pub programs: PathBuf,
}

impl Toolbox {
    /// Written when the installation is complete.
    fn texlive_mark(&self) -> PathBuf {
        self.texlive_folder().join("ream-scheme")
    }

    fn texlive_folder(&self) -> PathBuf {
        self.root.join("texlive")
    }

    /// The installed TeX Live, if it is complete.
    pub fn texlive(&self) -> Option<TexLive> {
        self.unpacked_texlive().filter(TexLive::has_latexmk)
    }

    /// Perhaps still without the programs that are added last.
    fn unpacked_texlive(&self) -> Option<TexLive> {
        let name = fs::read_to_string(self.texlive_mark()).ok()?;
        let scheme = Scheme::ALL.into_iter().find(|it| it.name() == name)?;
        // There is one folder, named after the kind of computer.
        let programs = fs::read_dir(self.texlive_folder().join("bin")).ok()?;
        let programs = programs.flatten().next()?.path();
        Some(TexLive { scheme, programs })
    }

    /// Installs TeX Live, or adds what is missing for a larger scheme. Blocks
    /// until done.
    pub fn install_texlive(&self, scheme: Scheme, progress: &Progress) -> Result<()> {
        if let Some(installed) = self.texlive() {
            // Not complete any more if this is interrupted, but still usable.
            installed.add(&[&format!("scheme-{}", scheme.name())], progress)?;
            if scheme > installed.scheme {
                fs::write(self.texlive_mark(), scheme.name())?;
            }
            return Ok(());
        }
        let mut result = Ok(());
        if self.unpacked_texlive().is_none_or(|it| it.scheme != scheme) {
            result = self.install_new_texlive(scheme, progress);
        }
        let result = result.and_then(|()| {
            let texlive = self.unpacked_texlive();
            let texlive = texlive.context("its programs are missing")?;
            texlive.add(&["latexmk", "biber"], progress)
        });
        // Half an installation takes much space and is of no use. But if only
        // the last step failed, the next attempt goes on from there.
        if result.is_err() && (progress.is_cancelled() || self.unpacked_texlive().is_none()) {
            self.remove_texlive().ok();
        }
        result
    }

    fn install_new_texlive(&self, scheme: Scheme, progress: &Progress) -> Result<()> {
        ensure!(
            cfg!(windows) || on_path("perl").is_some(),
            "TeX Live needs Perl, which this system does not have"
        );
        let folder = self.texlive_folder();
        fs::create_dir_all(&self.root)?;
        for old in fs::read_dir(&self.root)?.flatten() {
            // From when Ream was closed during an installation.
            if old.file_name().to_string_lossy().starts_with(STAGING) {
                fs::remove_dir_all(old.path()).ok();
            }
        }
        let staging = tempfile::Builder::new()
            .prefix(STAGING)
            .tempdir_in(&self.root)?;
        let installer = retry(progress, || fetch_installer(staging.path(), progress))?;
        let profile = staging.path().join("profile");
        fs::write(&profile, describe(&folder, scheme)?)?;

        let install = || {
            // What an interrupted installation left.
            self.remove_texlive()?;
            fs::create_dir_all(&folder)?;
            let mut command = if cfg!(windows) {
                Command::new(installer.join("install-tl-windows.bat"))
            } else {
                let mut command = Command::new("perl");
                command.arg(installer.join("install-tl"));
                command
            };
            command.arg("-no-gui").arg("-profile").arg(&profile);
            run(&mut command, progress)
        };
        retry(progress, install)?;
        fs::write(self.texlive_mark(), scheme.name())?;
        Ok(())
    }

    pub fn remove_texlive(&self) -> io::Result<()> {
        // First, so that half of it does not count as installed.
        for removed in [
            fs::remove_file(self.texlive_mark()),
            fs::remove_dir_all(self.texlive_folder()),
        ] {
            if let Err(error) = removed
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

impl TexLive {
    fn has_latexmk(&self) -> bool {
        let name = format!("latexmk{}", consts::EXE_SUFFIX);
        self.programs.join(name).is_file()
    }

    fn manager(&self) -> Command {
        let name = if cfg!(windows) { "tlmgr.bat" } else { "tlmgr" };
        let mut command = Command::new(self.programs.join(name));
        command.env("PATH", with_path(&self.programs));
        command
    }

    fn add(&self, packages: &[&str], progress: &Progress) -> Result<()> {
        let install = || run(self.manager().arg("install").args(packages), progress);
        retry(progress, install).map(drop)
    }

    /// Installs the package with a file that a document asked for, such as
    /// `multirow.sty`, and returns the name of the package.
    pub fn install_file(&self, file: &str, progress: &Progress) -> Result<String> {
        // The name comes from a document and becomes part of a pattern.
        let is_plain = |it: char| it.is_ascii_alphanumeric() || "-_.".contains(it);
        ensure!(
            !file.is_empty() && file.chars().all(is_plain),
            "{file} is not the name of a package file"
        );
        let pattern = format!("/{}$", file.replace('.', "\\."));
        let arguments = ["search", "--global", "--file", &pattern];
        let found = retry(progress, || run(self.manager().args(arguments), progress))?;
        let package = package_with(&found, file)
            .with_context(|| format!("no package in TeX Live has {file}"))?;
        self.add(&[&package], progress)?;
        Ok(package)
    }
}

/// Every attempt gets another mirror, and there is often one that is broken.
fn retry<T>(progress: &Progress, mut work: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempts = 4;
    loop {
        attempts -= 1;
        let result = work();
        if result.is_ok() || attempts == 0 || progress.is_cancelled() {
            return result;
        }
        progress.reset();
        thread::sleep(Duration::from_secs(1));
    }
}

/// `PATH` with the programs in this folder first.
pub fn with_path(programs: &Path) -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let all = [programs.to_path_buf()]
        .into_iter()
        .chain(std::env::split_paths(&path));
    // Fails only if a folder has the separator in its name.
    std::env::join_paths(all).unwrap_or(path)
}

/// Picks from what `tlmgr search` prints: packages, each with its files below.
fn package_with(found: &str, file: &str) -> Option<String> {
    let mut packages = found.lines().filter_map(|line| {
        let name = line.strip_suffix(':')?;
        let is_name = !name.is_empty() && !name.contains(char::is_whitespace);
        // Those with a dot are for one kind of computer.
        (is_name && !name.contains('.')).then_some(name)
    });
    let stem = Path::new(file).file_stem()?.to_str()?;
    let first = packages.next()?;
    let same = [first].into_iter().chain(packages).find(|it| *it == stem);
    Some(same.unwrap_or(first).to_string())
}

/// Answers for the installer, which then asks nothing.
fn describe(folder: &Path, scheme: Scheme) -> Result<String> {
    let folder = folder.to_str().context("the folder has an unusual name")?;
    let folder = folder.replace('\\', "/");
    let mut profile = format!(
        "selected_scheme scheme-{}\nTEXDIR {folder}\n",
        scheme.name()
    );
    for (name, part) in [
        ("TEXMFLOCAL", "texmf-local"),
        ("TEXMFHOME", "texmf-local"),
        ("TEXMFSYSCONFIG", "texmf-config"),
        ("TEXMFCONFIG", "texmf-config"),
        ("TEXMFSYSVAR", "texmf-var"),
        ("TEXMFVAR", "texmf-var"),
    ] {
        profile += &format!("{name} {folder}/{part}\n");
    }
    // Leaves the rest of the system alone.
    profile += "instopt_portable 1\ninstopt_adjustpath 0\n";
    for option in [
        "install_docfiles",
        "install_srcfiles",
        "autobackup",
        "desktop_integration",
        "file_assocs",
    ] {
        profile += &format!("tlpdbopt_{option} 0\n");
    }
    Ok(profile)
}

/// Downloads the installer, makes sure that it comes from the makers of TeX
/// Live, and returns the folder it is in.
fn fetch_installer(staging: &Path, progress: &Progress) -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "install-tl.zip"
    } else {
        "install-tl-unx.tar.gz"
    };
    // All from one mirror, as others may be a day behind.
    let mut response = http()
        .get(format!("{SOURCE}{name}"))
        .call()
        .context("downloading")?;
    let mirror = ureq::ResponseExt::get_uri(&response).to_string();
    progress.set_total(response.body().content_length().unwrap_or(0));
    let mut archive = tempfile::tempfile_in(staging)?;
    let mut body = response.body_mut().as_reader();
    fetch(&mut body, &mut archive, 200_000_000, None, progress)?;
    let small = |ending: &str| -> Result<String> {
        let mut response = http().get(format!("{mirror}{ending}")).call()?;
        Ok(response.body_mut().read_to_string()?)
    };
    let sums = small(".sha512").context("downloading the checksum")?;
    let signature = small(".sha512.asc").context("downloading the signature")?;
    ensure!(
        is_signed(&sums, &signature) && is_listed(&sums, name, &mut archive)?,
        "the installer of TeX Live is damaged or was changed, so it was not used"
    );
    // A new one, as an earlier attempt may have left files.
    let files = tempfile::tempdir_in(staging)?.keep();
    ensure!(unpack_all(&mut archive, &files)?, "unknown kind of archive");
    // Everything is in one folder with the date in its name.
    let folder = fs::read_dir(&files)?.next().context("an empty archive")??;
    progress.reset();
    Ok(folder.path())
}

/// Whether a list like that of `sha512sum` has this file with its content.
fn is_listed(sums: &str, name: &str, archive: &mut File) -> Result<bool> {
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 64 * 1024];
    io::Seek::rewind(archive)?;
    loop {
        let count = archive.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let found: String = hash
        .finalize()
        .iter()
        .map(|it| format!("{it:02x}"))
        .collect();
    Ok(sums
        .lines()
        .any(|line| line.split_whitespace().eq([found.as_str(), name])))
}

fn is_signed(text: &str, signature: &str) -> bool {
    check_signature(text, signature).is_some()
}

/// Checks a detached OpenPGP signature (RFC 4880) by the key of TeX Live. Only
/// the kind that TeX Live uses is known: version 4, RSA with SHA-512.
fn check_signature(text: &str, signature: &str) -> Option<()> {
    const ONE_PACKET_TWO_BYTE_LENGTH: u8 = 0x89;
    const RSA: u8 = 1;
    const SHA512: u8 = 10;

    let body = signature
        .split_once("-----BEGIN PGP SIGNATURE-----")?
        .1
        .split_once("-----END PGP SIGNATURE-----")?
        .0
        .replace('\r', "");
    // Header lines end with an empty one, and a checksum follows the data.
    let encoded: String = body
        .split_once("\n\n")?
        .1
        .lines()
        .take_while(|line| !line.starts_with('='))
        .collect();
    let packet = BASE64_STANDARD.decode(encoded).ok()?;
    let (head, rest) = packet.split_first_chunk::<3>()?;
    if head[0] != ONE_PACKET_TWO_BYTE_LENGTH {
        return None;
    }
    let packet = rest.get(..usize::from(u16::from_be_bytes([head[1], head[2]])))?;
    let &[4, kind, RSA, SHA512, high, low, ..] = packet else {
        return None;
    };
    let hashed_end = 6 + usize::from(u16::from_be_bytes([high, low]));
    let hashed = packet.get(..hashed_end)?;
    let unhashed = packet.get(hashed_end..)?;
    let (length, unhashed) = unhashed.split_first_chunk::<2>()?;
    let rest = unhashed.get(usize::from(u16::from_be_bytes(*length))..)?;
    // Two bytes of the hash, then the length of the number in bits.
    let (_, rest) = rest.split_first_chunk::<2>()?;
    let (_, number) = rest.split_first_chunk::<2>()?;

    let mut message = match kind {
        0 => text.as_bytes().to_vec(),
        // Text is signed with the line ends of Windows.
        1 => text
            .replace("\r\n", "\n")
            .replace('\n', "\r\n")
            .into_bytes(),
        _ => return None,
    };
    message.extend_from_slice(hashed);
    message.extend_from_slice(&[4, 0xff]);
    message.extend_from_slice(&u32::try_from(hashed_end).ok()?.to_be_bytes());

    let digits: Vec<u8> = SIGNING_KEY
        .bytes()
        .filter(|it| !it.is_ascii_whitespace())
        .collect();
    let modulus: Vec<u8> = digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<_>>()?;
    // The number is written without leading zeros.
    let mut padded = vec![0; modulus.len().checked_sub(number.len())?];
    padded.extend_from_slice(number);
    let key = RsaPublicKeyComponents {
        n: modulus.as_slice(),
        e: &[1, 0, 1],
    };
    key.verify(&RSA_PKCS1_2048_8192_SHA512, &message, &padded)
        .ok()
}

/// Runs the installer or the manager and returns what it printed. Shows the
/// packages as progress.
fn run(command: &mut Command, progress: &Progress) -> Result<String> {
    for (name, _) in std::env::vars_os() {
        // Settings for another TeX would lead this one astray.
        let name_text = name.to_string_lossy().to_ascii_uppercase();
        if name_text.starts_with("TEXMF") || name_text.starts_with("TEXLIVE_") {
            command.env_remove(&name);
        }
    }
    command
        .env("TEXLIVE_INSTALL_ENV_NOCHECK", "1")
        .env("TEXLIVE_INSTALL_NO_WELCOME", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // It starts other programs, which have to stop with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    let mut child = command.spawn().context("starting TeX Live")?;

    let mut last = VecDeque::new();
    let (sender, lines) = mpsc::channel();
    let outputs: [Option<Box<dyn io::Read + Send>>; 2] = [
        child.stdout.take().map(|it| Box::new(it) as _),
        child.stderr.take().map(|it| Box::new(it) as _),
    ];
    for output in outputs.into_iter().flatten() {
        let sender = sender.clone();
        thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim_end().to_string();
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
    }
    drop(sender);

    let mut printed = String::new();
    let status = loop {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if let Some((done, total)) = packages(&line) {
                    progress.set_packages(done, total);
                }
                if !line.trim().is_empty() {
                    last.push_back(line.clone());
                }
                if last.len() > 3 {
                    last.pop_front();
                }
                printed.push_str(&line);
                printed.push('\n');
            }
            // A program that outlives it could hold on to the output.
            Err(error) => {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                if error == RecvTimeoutError::Disconnected {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        if progress.is_cancelled() {
            stop(&mut child);
            child.wait()?;
            bail!("cancelled");
        }
    };
    if !status.success() {
        let last: Vec<String> = last.into();
        bail!("TeX Live says: {}", last.join(" "));
    }
    Ok(printed)
}

/// `Installing [012/136, time/total: 00:01/00:06]: bibtex [15k]`
fn packages(line: &str) -> Option<(u64, u64)> {
    let start = line.find('[')?;
    let is_step = line.starts_with("Installing [") || start == 0;
    let (count, _) = line[start + 1..].split_once(',')?;
    let (done, total) = count.split_once('/')?;
    is_step.then_some((done.parse().ok()?, total.parse().ok()?))
}

#[cfg(unix)]
fn stop(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = Pid::from_raw(child.id().cast_signed()) {
        kill_process_group(group, Signal::KILL).ok();
    }
}

#[cfg(windows)]
fn stop(child: &mut Child) {
    crate::hidden("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();
    child.kill().ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMS: &str = include_str!("texlive/example.sha512");
    const SIGNATURE: &str = include_str!("texlive/example.sha512.asc");

    #[test]
    fn knows_the_signature_of_tex_live() {
        assert!(is_signed(SUMS, SIGNATURE));
        assert!(!is_signed(&SUMS.replace('1', "2"), SIGNATURE));
        assert!(!is_signed("", SIGNATURE));
        assert!(!is_signed(SUMS, ""));
        // Damage anywhere must neither pass nor crash.
        for index in (0..SIGNATURE.len()).step_by(7) {
            assert!(!is_signed(SUMS, &SIGNATURE[..index]));
        }
    }

    #[test]
    fn reads_how_far_it_is() {
        let line = "Installing [012/136, time/total: 00:01/00:06]: bibtex [15k]";
        assert_eq!(packages(line), Some((12, 136)));
        let line = "[2/4, 00:07/00:07] install: biber [1k]";
        assert_eq!(packages(line), Some((2, 4)));
        assert_eq!(packages("[22:20:10] running mktexlsr"), None);
        assert_eq!(packages("install-tl: prefetching 4 containers"), None);
    }

    #[test]
    fn finds_the_package_with_a_file() {
        let found = "\
tlmgr: package repository https://example.org/tlnet (verified)
other:
\ttexmf-dist/tex/latex/other/multirow.sty
multirow:
\ttexmf-dist/tex/latex/multirow/multirow.sty
";
        assert_eq!(package_with(found, "multirow.sty").unwrap(), "multirow");
        assert_eq!(package_with(found, "bigdelim.sty").unwrap(), "other");
        let nothing = found.lines().next().unwrap();
        assert_eq!(package_with(nothing, "multirow.sty"), None);
    }

    #[test]
    fn an_interrupted_installation_does_not_count() {
        let root = tempfile::tempdir().unwrap();
        let toolbox = Toolbox::new(root.path().into());
        let programs = toolbox.texlive_folder().join("bin").join("x86_64-linux");
        fs::create_dir_all(&programs).unwrap();
        assert_eq!(toolbox.texlive(), None);
        fs::write(toolbox.texlive_mark(), "medium").unwrap();
        assert_eq!(toolbox.texlive(), None);
        assert!(toolbox.unpacked_texlive().is_some());
        let latexmk = format!("latexmk{}", consts::EXE_SUFFIX);
        fs::write(programs.join(latexmk), "").unwrap();
        let scheme = Scheme::Medium;
        assert_eq!(toolbox.texlive(), Some(TexLive { scheme, programs }));
        toolbox.remove_texlive().unwrap();
        toolbox.remove_texlive().unwrap();
        assert_eq!(toolbox.texlive(), None);
    }

    #[test]
    fn tries_other_mirrors() {
        let mut attempts = 0;
        let found = retry(&Progress::default(), || {
            attempts += 1;
            ensure!(attempts == 2, "broken");
            Ok(attempts)
        });
        assert_eq!(found.unwrap(), 2);
    }

    #[test]
    #[ignore = "downloads hundreds of megabytes"]
    fn installs_stops_and_adds() {
        // Next to the sources: some systems keep temporary files in memory.
        let place = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let root = tempfile::tempdir_in(place.canonicalize().unwrap()).unwrap();
        let toolbox = Toolbox::new(root.path().join("with a space"));

        let progress = Progress::default();
        let watched = progress.clone();
        let stopper = thread::spawn(move || {
            while watched.packages().is_none_or(|(done, _)| done < 20) {
                thread::sleep(Duration::from_millis(20));
            }
            watched.cancel();
        });
        let stopped = toolbox.install_texlive(Scheme::Small, &progress);
        assert_eq!(stopped.unwrap_err().to_string(), "cancelled");
        stopper.join().unwrap();
        assert!(!toolbox.texlive_folder().exists());

        let progress = Progress::default();
        toolbox.install_texlive(Scheme::Small, &progress).unwrap();
        let texlive = toolbox.texlive().unwrap();
        let left: Vec<_> = fs::read_dir(&toolbox.root).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{left:?}");

        let package = texlive.install_file("quoting.sty", &progress);
        assert_eq!(package.unwrap(), "quoting");
        let nothing = texlive.install_file("ream-nonsense.sty", &progress);
        assert!(nothing.unwrap_err().to_string().contains("no package"));
        assert!(texlive.install_file("../a.sty", &progress).is_err());
    }
}
