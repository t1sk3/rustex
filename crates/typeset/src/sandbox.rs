//! A sandbox of the operating system around LaTeX builds, as a second
//! layer under TeX's own rules: whatever a document asks for, the build
//! writes only into the project, its build folders, TeX's caches and the
//! temporary folder, and reads nothing of the user's home folder but the
//! project, TeX and fonts.
//!
//! Linux uses Landlock (kernel 5.13 and later; all of it from 6.7), macOS
//! `sandbox-exec`. Windows has none yet: there TeX's own rules are all.

use std::{env, ffi::OsStr, path::PathBuf, process::Command};

/// How well a build is kept in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    /// Not at all: no sandbox on this system, or it was turned off.
    None,
    /// Partly: an old Linux keeps writes to the allowed places, but not
    /// every way to change a file, or not the network.
    Partial,
    /// Files: writes, reads of the home folder, and emptying files.
    Files,
    /// Files and the network.
    Full,
}

/// Where a build may go.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Read and write, with all below. The system's temporary folder is
    /// not among them: give the build one of its own in `TMPDIR`.
    pub write: Vec<PathBuf>,
    /// Read, and run programs, with all below; in the home folder. Outside
    /// of it everything can be read but Ream's temporary folders.
    pub read: Vec<PathBuf>,
    /// Whether the build may use the network, as Tectonic does for its
    /// packages.
    pub network: bool,
    /// Whether it may read all of the home folder, as in the user's own
    /// projects, which may use pictures from elsewhere. Writes stay kept in.
    pub reads_home: bool,
}

/// Turned off by the user, for a TeX that the sandbox stops.
fn is_turned_off() -> bool {
    env::var_os("REAM_NO_SANDBOX").is_some_and(|it| !it.is_empty())
}

/// The home folder, with links resolved.
fn home() -> Option<PathBuf> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|it| it.is_absolute())?;
    home.canonicalize().ok()
}

/// The places with links resolved, without those that do not exist.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn resolved(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths: Vec<_> = paths
        .iter()
        .filter_map(|it| it.canonicalize().ok())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// What can be read in full: everything beside the folders that lead to
/// the `kept` ones, at each level, as a sandbox can only allow and not
/// forbid.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn beside(kept: &[PathBuf]) -> Vec<PathBuf> {
    let mut readable = Vec::new();
    let mut folders: Vec<_> = kept.iter().flat_map(|it| it.ancestors().skip(1)).collect();
    folders.sort();
    folders.dedup();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(real) = entry.path().canonicalize() else {
                continue;
            };
            // Also a link such as /home to /var/home.
            if !kept.iter().any(|it| it.starts_with(&real)) {
                readable.push(real);
            }
        }
    }
    readable.sort();
    readable.dedup();
    readable
}

/// What a build must not read: the home folder, and Ream's temporary
/// folders, with the unsaved text and builds of other projects.
fn kept_from_builds(home: PathBuf) -> Vec<PathBuf> {
    let mut kept = vec![home];
    kept.extend(crate::scratch::folder().canonicalize().ok());
    kept
}

/// A command for `program`, kept to `places`, and how well.
pub fn command(program: &OsStr, places: &Places) -> (Command, Strength) {
    if is_turned_off() {
        return (Command::new(program), Strength::None);
    }
    let Some(home) = home() else {
        return (Command::new(program), Strength::None);
    };
    // /dev/null and the terminal.
    let mut places = places.clone();
    places.write.push(PathBuf::from("/dev"));
    let kept = if places.reads_home {
        crate::scratch::folder()
            .canonicalize()
            .ok()
            .into_iter()
            .collect()
    } else {
        kept_from_builds(home)
    };
    system::command(program, &places, &kept)
}

/// Whether builds are kept in at all here, and how well: for the settings
/// and the documentation.
pub fn strength(network: bool) -> Strength {
    let places = Places {
        network,
        ..Places::default()
    };
    command(OsStr::new("true"), &places).1
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        ffi::OsStr,
        os::{
            fd::{AsRawFd as _, OwnedFd},
            unix::process::CommandExt as _,
        },
        path::PathBuf,
        process::Command,
    };

    use landlock::{
        ABI, Access as _, AccessFs, AccessNet, CompatLevel, Compatible as _, Ruleset,
        RulesetAttr as _, RulesetCreatedAttr as _, path_beneath_rules,
    };

    use super::{Places, Strength, beside, resolved};

    /// The newest rules that Ream asks for; older kernels give what they have.
    const ABI_ASKED: ABI = ABI::V4;

    /// What the kernel offers, by trying the strongest rules first.
    fn offered(network: bool) -> Strength {
        let strict = |abi: ABI, net: bool| {
            let ruleset = Ruleset::default()
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessFs::from_all(abi));
            let ruleset = match ruleset {
                Ok(it) if net => it.handle_access(AccessNet::from_all(abi)),
                other => other,
            };
            ruleset.and_then(|it| it.create()).is_ok()
        };
        if strict(ABI::V3, false) {
            if network || strict(ABI::V4, true) {
                Strength::Full
            } else {
                Strength::Files
            }
        } else if strict(ABI::V1, false) {
            Strength::Partial
        } else {
            Strength::None
        }
    }

    fn ruleset(places: &Places, kept: &[PathBuf]) -> Option<OwnedFd> {
        let read = AccessFs::from_read(ABI_ASKED);
        let all = AccessFs::from_all(ABI_ASKED);
        let mut readable = beside(kept);
        readable.extend(resolved(&places.read));
        let ruleset = Ruleset::default()
            .set_compatibility(CompatLevel::BestEffort)
            .handle_access(all)
            .ok()?;
        let ruleset = if places.network {
            ruleset
        } else {
            ruleset.handle_access(AccessNet::from_all(ABI_ASKED)).ok()?
        };
        let created = ruleset
            .create()
            .ok()?
            .add_rules(path_beneath_rules(&readable, read))
            .ok()?
            .add_rules(path_beneath_rules(resolved(&places.write), all))
            .ok()?;
        created.into()
    }

    pub fn command(program: &OsStr, places: &Places, kept: &[PathBuf]) -> (Command, Strength) {
        let mut command = Command::new(program);
        let strength = offered(places.network);
        if strength == Strength::None {
            return (command, strength);
        }
        let Some(fd) = ruleset(places, kept) else {
            return (command, Strength::None);
        };
        // `pre_exec` runs between fork and
        // exec, where only system calls that allocate nothing are safe, and
        // these two are such calls. Landlock has to be applied in the child,
        // as it cannot be lifted again.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::syscall(libc::SYS_landlock_restrict_self, fd.as_raw_fd(), 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        (command, strength)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::{
        ffi::OsStr,
        fmt::Write as _,
        path::{Path, PathBuf},
        process::Command,
    };

    use super::{Places, Strength, resolved};

    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

    /// A path as a string of the sandbox's language.
    fn quoted(path: &Path) -> Option<String> {
        let path = path.to_str()?;
        Some(format!(
            "\"{}\"",
            path.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    }

    /// The rules: the later ones win. Only the contents of what is kept
    /// are kept out: TeX still looks up the folders on the way to its own,
    /// such as the home folder above TinyTeX.
    pub(super) fn profile(places: &Places, kept: &[PathBuf]) -> Option<String> {
        let mut profile = String::from("(version 1)\n(allow default)\n");
        writeln!(profile, "(deny file-write* (subpath \"/\"))").ok()?;
        for path in kept {
            writeln!(profile, "(deny file-read-data (subpath {}))", quoted(path)?).ok()?;
        }
        // `file-read-data` by name as well: a rule for one operation wins
        // over a later one for all of them, such as TinyTeX in the home.
        for path in resolved(&places.read) {
            let path = quoted(&path)?;
            writeln!(
                profile,
                "(allow file-read* file-read-data (subpath {path}))"
            )
            .ok()?;
        }
        for path in resolved(&places.write) {
            let path = quoted(&path)?;
            writeln!(
                profile,
                "(allow file-read* file-read-data file-write* (subpath {path}))"
            )
            .ok()?;
        }
        if !places.network {
            writeln!(profile, "(deny network-outbound (remote ip))").ok()?;
            writeln!(profile, "(deny network-inbound (local ip))").ok()?;
        }
        Some(profile)
    }

    pub fn command(program: &OsStr, places: &Places, kept: &[PathBuf]) -> (Command, Strength) {
        let profile = profile(places, kept);
        match profile {
            Some(profile) if Path::new(SANDBOX_EXEC).exists() => {
                let mut command = Command::new(SANDBOX_EXEC);
                command.arg("-p").arg(profile).arg(program);
                let strength = if places.network {
                    Strength::Files
                } else {
                    Strength::Full
                };
                (command, strength)
            }
            _ => (Command::new(program), Strength::None),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod system {
    use std::{ffi::OsStr, path::PathBuf, process::Command};

    use super::{Places, Strength};

    pub fn command(program: &OsStr, _: &Places, _: &[PathBuf]) -> (Command, Strength) {
        (Command::new(program), Strength::None)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use super::*;

    /// A shell in the sandbox, for `script`; whether it succeeded.
    fn shell(script: &str, places: &Places) -> (bool, Strength) {
        let (mut command, strength) = command(OsStr::new("/bin/sh"), places);
        let status = command.args(["-c", script]).status().unwrap();
        (status.success(), strength)
    }

    #[test]
    fn a_build_writes_only_where_it_may_and_reads_none_of_home() {
        let Some(home) = home() else {
            return;
        };
        // A project and a private file, both in the home folder, as a
        // user's would be.
        let Ok(inside) = tempfile::Builder::new()
            .prefix(".ream-sandbox-test-")
            .tempdir_in(&home)
        else {
            return;
        };
        let project = inside.path().join("project");
        let private = inside.path().join("private");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("secret"), "secret").unwrap();
        let places = Places {
            write: vec![project.clone()],
            ..Places::default()
        };
        let (wrote, strength) = shell(
            &format!("echo hi > '{}'", project.join("out.txt").display()),
            &places,
        );
        assert!(wrote, "writing in the project");
        if strength == Strength::None {
            eprintln!("no sandbox on this system");
            return;
        }
        let (escaped, _) = shell(
            &format!("echo hi > '{}'", private.join("out.txt").display()),
            &places,
        );
        assert!(!escaped, "writing beside the project");
        assert!(!private.join("out.txt").exists());
        let (read, _) = shell(
            &format!("cat '{}'", private.join("secret").display()),
            &places,
        );
        assert!(!read, "reading a private file");
        if strength >= Strength::Files {
            let (emptied, _) = shell(
                &format!(": > '{}'", private.join("secret").display()),
                &places,
            );
            assert!(!emptied);
            assert_eq!(
                fs::read_to_string(private.join("secret")).unwrap(),
                "secret"
            );
        }
        // Nor what Ream keeps of other projects.
        let other = crate::scratch::new_folder("other-").unwrap();
        fs::write(other.path().join("unsaved.tex"), "unsaved").unwrap();
        let (read, _) = shell(
            &format!("cat '{}'", other.path().join("unsaved.tex").display()),
            &places,
        );
        assert!(!read, "reading Ream's temporary folders");
        // Programs of the system still run, and read what they need.
        let (ran, _) = shell("ls /usr > /dev/null", &places);
        assert!(ran);
        // What may be read inside the home folder is read, such as TinyTeX.
        let tex = inside.path().join("TinyTeX");
        fs::create_dir_all(&tex).unwrap();
        fs::write(tex.join("latexmk"), "script").unwrap();
        let with_tex = Places {
            read: vec![tex.clone()],
            ..places.clone()
        };
        let (read, _) = shell(
            &format!("cat '{}'", tex.join("latexmk").display()),
            &with_tex,
        );
        assert!(read, "reading TeX in the home folder");
        let (read, _) = shell(
            &format!("cat '{}'", private.join("secret").display()),
            &with_tex,
        );
        assert!(!read, "reading a private file beside TeX");

        // The user's own projects read the home folder, but still write
        // only into the project.
        let own = Places {
            reads_home: true,
            ..places
        };
        let (read, _) = shell(&format!("cat '{}'", private.join("secret").display()), &own);
        assert!(read, "an own project reading a picture elsewhere");
        let (escaped, _) = shell(
            &format!("echo hi > '{}'", private.join("out.txt").display()),
            &own,
        );
        assert!(!escaped, "an own project writing beside it");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn what_is_beside_home_leaves_out_the_way_to_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let home = root.join("home").join("me");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join("home").join("other")).unwrap();
        fs::create_dir_all(root.join("usr")).unwrap();
        // A link to the way home, as /home to /var/home.
        std::os::unix::fs::symlink(root.join("home"), root.join("link")).unwrap();
        let beside = beside(std::slice::from_ref(&home));
        assert!(beside.contains(&root.join("usr")));
        assert!(beside.contains(&root.join("home").join("other")));
        assert!(!beside.iter().any(|it| home.starts_with(it)));
    }
}
