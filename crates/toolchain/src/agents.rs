//! AI agents from the public registry of the Agent Client Protocol.

use std::{
    collections::BTreeMap,
    env::{self, consts},
    fs::{self, File},
    io::{self, Read as _, Seek as _},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Progress, Tool, Toolbox, fetch, http, on_path, unpack_all};

const REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// Nothing in the registry comes close to this.
const MAX_DOWNLOAD: u64 = 2_000_000_000;

/// Agents that are not a program of their own need at least this Node.
const MIN_NODE: u32 = 22;

/// An agent that can be installed on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub license: String,
    source: Source,
    arguments: Vec<String>,
    environment: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
enum Source {
    Archive {
        url: String,
        /// Inside the archive.
        program: PathBuf,
        sha256: Option<String>,
    },
    /// A package for Node, with its version.
    Npm(String),
    /// A package for Python, with its version, that uv installs.
    Uv(String),
}

impl Offer {
    /// Whether the download can be compared with a published checksum.
    pub fn is_checked(&self) -> bool {
        // npm compares packages with the checksums of its registry.
        !matches!(self.source, Source::Archive { sha256: None, .. })
    }

    pub fn needs_node(&self) -> bool {
        matches!(self.source, Source::Npm(_))
    }

    /// Whether uv installs it, with a Python of its own if needed.
    pub fn needs_uv(&self) -> bool {
        matches!(self.source, Source::Uv(_))
    }
}

/// An agent in our folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Below the folder of the version.
    start: PathBuf,
    /// Whether `start` is a script for Node.
    is_script: bool,
    arguments: Vec<String>,
    environment: BTreeMap<String, String>,
}

/// How to start an installed agent.
#[derive(Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub environment: BTreeMap<String, String>,
}

/// Asks the registry what there is for this computer. Blocks.
pub fn offers() -> Result<Vec<Offer>> {
    let mut response = http().get(REGISTRY).call().context("asking the registry")?;
    let mut text = String::new();
    response
        .body_mut()
        .as_reader()
        .take(20_000_000)
        .read_to_string(&mut text)?;
    let platform = format!(
        "{}-{}",
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            consts::OS
        },
        consts::ARCH
    );
    parse(&text, &platform)
}

fn parse(text: &str, platform: &str) -> Result<Vec<Offer>> {
    let registry: Value = serde_json::from_str(text).context("reading the registry")?;
    let agents = registry["agents"].as_array();
    let agents = agents.context("the registry has an unknown format")?;
    // Skips what newer versions of the registry may add.
    Ok(agents
        .iter()
        .filter_map(|agent| parse_offer(agent, platform))
        .collect())
}

fn parse_offer(agent: &Value, platform: &str) -> Option<Offer> {
    let text = |name: &str| agent[name].as_str().map(str::to_string);
    let distribution = &agent["distribution"];
    let archive = &distribution["binary"][platform];
    let npm = &distribution["npx"];
    let uv = &distribution["uvx"];
    let (from, source) = if archive.is_object() {
        let url = archive["archive"].as_str()?;
        if !url.starts_with("https://") {
            return None;
        }
        let source = Source::Archive {
            url: url.to_string(),
            program: relative_path(archive["cmd"].as_str()?)?,
            sha256: archive["sha256"].as_str().map(str::to_lowercase),
        };
        (archive, source)
    } else if let Some(package) = uv["package"].as_str() {
        // A name with a version, such as `a==1.2` or `a@1.2`; never an
        // option, a path or an address.
        let is_plain = package.starts_with(|it: char| it.is_ascii_alphanumeric())
            && package
                .chars()
                .all(|it| it.is_ascii_alphanumeric() || "._+-=@".contains(it));
        if !is_plain {
            return None;
        }
        (uv, Source::Uv(package.to_string()))
    } else {
        let package = npm["package"].as_str()?;
        // Must not be taken for an option, a folder or an address.
        let is_plain = package.starts_with(|it: char| it == '@' || it.is_ascii_alphanumeric())
            && package
                .chars()
                .all(|it| it.is_ascii_alphanumeric() || "@/._+-".contains(it))
            && package.matches('/').count() == usize::from(package.starts_with('@'));
        if !is_plain {
            return None;
        }
        (npm, Source::Npm(package.to_string()))
    };
    let arguments = from["args"].as_array().into_iter().flatten();
    let environment = from["env"].as_object().into_iter().flatten();
    let offer = Offer {
        id: text("id")?,
        name: text("name")?,
        version: text("version")?,
        description: text("description").unwrap_or_default(),
        license: text("license").unwrap_or_default(),
        source,
        arguments: arguments
            .map(|it| it.as_str().map(str::to_string))
            .collect::<Option<_>>()?,
        environment: environment
            .map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
            .collect::<Option<_>>()?,
    };
    (is_folder_name(&offer.id) && is_folder_name(&offer.version)).then_some(offer)
}

/// Both become names of folders.
fn is_folder_name(name: &str) -> bool {
    name.starts_with(|it: char| it.is_ascii_alphanumeric())
        && !name.ends_with('.')
        && name
            .chars()
            .all(|it| it.is_ascii_alphanumeric() || "._+-".contains(it))
}

/// The registry mixes both kinds of slashes. `None` if it leads elsewhere.
fn relative_path(text: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in text.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            _ if part.contains(':') => return None,
            _ => path.push(part),
        }
    }
    (!path.as_os_str().is_empty() && !text.starts_with(['/', '\\'])).then_some(path)
}

/// A Node that can install packages.
struct Node {
    program: PathBuf,
    /// The script of our own npm, or the npm that belongs to the system.
    npm: PathBuf,
    is_ours: bool,
}

impl Node {
    /// Lets programs that the agent starts find the same Node.
    fn search_path(&self) -> Option<String> {
        let folder = self.program.parent()?.to_path_buf();
        let others = env::var_os("PATH").unwrap_or_default();
        let folders = std::iter::once(folder).chain(env::split_paths(&others));
        env::join_paths(folders).ok()?.into_string().ok()
    }
}

impl Toolbox {
    fn agents_folder(&self) -> PathBuf {
        self.root.join("agents")
    }

    /// What is installed here, by name.
    pub fn agents(&self) -> Vec<InstalledAgent> {
        let folders = fs::read_dir(self.agents_folder()).into_iter().flatten();
        let mut agents: Vec<InstalledAgent> = folders
            .flatten()
            .filter_map(|folder| {
                let text = fs::read(folder.path().join("agent.json")).ok()?;
                serde_json::from_slice(&text).ok()
            })
            .collect();
        agents.sort_by_key(|it| it.name.to_lowercase());
        agents
    }

    pub fn launch(&self, agent: &InstalledAgent) -> Result<Launch> {
        let folder = self.agents_folder().join(&agent.id).join(&agent.version);
        let start = folder.join(&agent.start);
        ensure!(start.is_file(), "its files are missing; install it again");
        let mut environment = agent.environment.clone();
        if !agent.is_script {
            return Ok(Launch {
                program: start,
                arguments: agent.arguments.clone(),
                environment,
            });
        }
        let node = self
            .node()
            .context("it needs Node, which is no longer there; install the agent again")?;
        if node.is_ours
            && let Some(path) = node.search_path()
        {
            environment.insert("PATH".into(), path);
        }
        let mut arguments = vec![start.to_string_lossy().into_owned()];
        arguments.extend(agent.arguments.iter().cloned());
        Ok(Launch {
            program: node.program,
            arguments,
            environment,
        })
    }

    /// Installs or updates an agent, and Node if it needs that. Blocks.
    pub fn install_agent(&self, offer: &Offer, progress: &Progress) -> Result<()> {
        let parent = self.agents_folder().join(&offer.id);
        fs::create_dir_all(&parent)?;
        let result = self.install_agent_into(&parent, offer, progress);
        if result.is_err() {
            // Only succeeds if nothing was installed before.
            fs::remove_dir(&parent).ok();
        }
        result
    }

    fn install_agent_into(&self, parent: &Path, offer: &Offer, progress: &Progress) -> Result<()> {
        let staging = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(parent)?;
        let files = staging.path().join("files");
        fs::create_dir(&files)?;
        let (start, is_script) = match &offer.source {
            Source::Archive {
                url,
                program,
                sha256,
            } => {
                let mut response = http().get(url).call().context("downloading")?;
                progress.set_total(response.body().content_length().unwrap_or_default());
                let mut archive = tempfile::tempfile_in(staging.path())?;
                let mut body = response.body_mut().as_reader();
                fetch(
                    &mut body,
                    &mut archive,
                    MAX_DOWNLOAD,
                    sha256.as_deref(),
                    progress,
                )?;
                unpack_agent(&mut archive, &files, program)?;
                (program.clone(), false)
            }
            Source::Npm(package) => {
                let node = match self.node() {
                    Some(node) => node,
                    None => {
                        self.install(Tool::Node, progress)?;
                        self.node()
                            .context(tr!("Node does not run on this computer"))?
                    }
                };
                // npm does not say how far it is.
                progress.reset();
                npm_install(&node, package, &files, progress)?;
                find_script(package, &files)?
            }
            Source::Uv(package) => {
                let uv = match self.find(Tool::Uv) {
                    Some(uv) => uv,
                    None => self.install(Tool::Uv, progress)?,
                };
                progress.reset();
                let places = UvPlaces {
                    // Not in the folder of the version, as uv's environments
                    // know their own place; hidden, so that updates keep it.
                    tools: parent.join(".uv"),
                    python: self.agents_folder().join(".python"),
                    bin: files.join("bin"),
                };
                uv_install(&uv, package, &places, progress)?;
                let program =
                    Path::new("bin").join(format!("{}{}", uv_command(package), consts::EXE_SUFFIX));
                ensure!(
                    files.join(&program).is_file(),
                    "the package has no program called {}",
                    uv_command(package)
                );
                (program, false)
            }
        };
        ensure!(!progress.is_cancelled(), "cancelled");
        let target = parent.join(&offer.version);
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        fs::rename(&files, &target)?;
        let installed = InstalledAgent {
            id: offer.id.clone(),
            name: offer.name.clone(),
            version: offer.version.clone(),
            start,
            is_script,
            arguments: offer.arguments.clone(),
            environment: offer.environment.clone(),
        };
        let description = staging.path().join("agent.json");
        fs::write(&description, serde_json::to_vec_pretty(&installed)?)?;
        fs::rename(description, parent.join("agent.json"))?;
        for old in fs::read_dir(parent)?.flatten() {
            let hidden = old.file_name().to_string_lossy().starts_with('.');
            if old.path().is_dir() && old.path() != target && !hidden {
                // On Windows this fails while the old version runs. The next
                // update tries again.
                fs::remove_dir_all(old.path()).ok();
            }
        }
        Ok(())
    }

    pub fn remove_agent(&self, id: &str) -> io::Result<()> {
        if !is_folder_name(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match fs::remove_dir_all(self.agents_folder().join(id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Ours, or else the system's if it is recent enough and has npm.
    fn node(&self) -> Option<Node> {
        if let Some(program) = self.downloaded(Tool::Node) {
            let folder = program.parent()?;
            let modules = if cfg!(windows) {
                folder.join("node_modules")
            } else {
                folder.parent()?.join("lib").join("node_modules")
            };
            return Some(Node {
                npm: modules.join("npm").join("bin").join("npm-cli.js"),
                program,
                is_ours: true,
            });
        }
        let program = on_path("node")?;
        let npm = if cfg!(windows) {
            program.with_file_name("npm.cmd")
        } else {
            on_path("npm")?
        };
        let output = crate::hidden(&program).arg("--version").output().ok()?;
        let version = String::from_utf8(output.stdout).ok()?;
        let major = version.trim().strip_prefix('v')?.split('.').next()?;
        let is_usable = npm.is_file() && major.parse::<u32>().ok()? >= MIN_NODE;
        is_usable.then_some(Node {
            program,
            npm,
            is_ours: false,
        })
    }
}

/// Some agents are a single program without an archive around it.
fn unpack_agent(archive: &mut File, files: &Path, program: &Path) -> Result<()> {
    let target = files.join(program);
    if !unpack_all(archive, files)? {
        if let Some(folder) = target.parent() {
            fs::create_dir_all(folder)?;
        }
        archive.rewind()?;
        io::copy(archive, &mut File::create(&target)?)?;
    }
    ensure!(
        target.is_file(),
        "the download does not contain {}",
        program.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Where uv puts an agent: its environment, the Python it may download,
/// and the program that starts it.
struct UvPlaces {
    tools: PathBuf,
    python: PathBuf,
    bin: PathBuf,
}

/// The program of a package, which uvx starts: its name without the
/// version.
fn uv_command(package: &str) -> &str {
    let end = package
        .find(['=', '@', '<', '>', '~', '!'])
        .unwrap_or(package.len());
    &package[..end]
}

fn uv_install(uv: &Path, package: &str, places: &UvPlaces, progress: &Progress) -> Result<()> {
    let mut output = tempfile::tempfile()?;
    let mut process = crate::hidden(uv)
        .args(["tool", "install", "--force", "--quiet", "--", package])
        .env("UV_TOOL_DIR", &places.tools)
        .env("UV_TOOL_BIN_DIR", &places.bin)
        .env("UV_PYTHON_INSTALL_DIR", &places.python)
        .env("UV_NO_MODIFY_PATH", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(output.try_clone()?)
        .spawn()
        .context("starting uv")?;
    let status = loop {
        if let Some(status) = process.try_wait()? {
            break status;
        }
        if progress.is_cancelled() {
            process.kill().ok();
            process.wait().ok();
            bail!("cancelled");
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        let mut text = String::new();
        output.rewind()?;
        output.read_to_string(&mut text).ok();
        let reason = text.lines().rfind(|it| !it.trim().is_empty());
        bail!("uv failed: {}", reason.unwrap_or("it did not say why"));
    }
    Ok(())
}

fn npm_install(node: &Node, package: &str, files: &Path, progress: &Progress) -> Result<()> {
    let mut command = if node.is_ours {
        let mut command = crate::hidden(&node.program);
        command.arg(&node.npm);
        command
    } else {
        crate::hidden(&node.npm)
    };
    if let Some(path) = node.search_path() {
        command.env("PATH", path);
    }
    let mut output = tempfile::tempfile()?;
    let mut process = command
        .args(["install", "--no-audit", "--no-fund", "--omit=dev"])
        .args(["--no-update-notifier", "--loglevel=error", "--prefix"])
        .arg(files)
        .args(["--", package])
        .current_dir(files)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(output.try_clone()?)
        .spawn()
        .context("starting npm")?;
    let status = loop {
        if let Some(status) = process.try_wait()? {
            break status;
        }
        if progress.is_cancelled() {
            process.kill().ok();
            process.wait().ok();
            bail!("cancelled");
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        let mut text = String::new();
        output.rewind()?;
        output.read_to_string(&mut text).ok();
        let reason = text.lines().find(|it| !it.trim().is_empty());
        bail!("npm failed: {}", reason.unwrap_or("it did not say why"));
    }
    Ok(())
}

/// What `npx` would start, and whether that is a script for Node.
fn find_script(package: &str, files: &Path) -> Result<(PathBuf, bool)> {
    let end = package.rfind('@').filter(|it| *it > 0);
    let name = &package[..end.unwrap_or(package.len())];
    let folder = Path::new("node_modules").join(name);
    let description = fs::read(files.join(&folder).join("package.json"))?;
    let description: Value = serde_json::from_slice(&description)?;
    let short = name.rsplit('/').next().unwrap_or(name);
    let program = match &description["bin"] {
        Value::String(path) => Some(path.as_str()),
        Value::Object(programs) => programs
            .get(short)
            .or_else(|| programs.values().next())
            .and_then(Value::as_str),
        _ => None,
    };
    let program = program.and_then(relative_path);
    let program = folder.join(program.context("the package contains no program")?);
    let mut start = Vec::new();
    File::open(files.join(&program))
        .context("the package lacks its program")?
        .take(200)
        .read_to_end(&mut start)?;
    let first = start.split(|it| *it == b'\n').next().unwrap_or_default();
    let first = String::from_utf8_lossy(first);
    let ending = program.extension().and_then(|it| it.to_str());
    let is_script = matches!(ending, Some("js" | "mjs" | "cjs"))
        || (first.starts_with("#!") && first.contains("node"));
    Ok((program, is_script))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn offer(agent: Value) -> Option<Offer> {
        let text = json!({ "agents": [agent] }).to_string();
        parse(&text, "linux-x86_64").unwrap().pop()
    }

    fn agent(distribution: Value) -> Value {
        json!({ "id": "a-b", "name": "A", "version": "1.0+2", "distribution": distribution })
    }

    #[test]
    fn prefers_programs_to_packages() {
        let archive = json!({ "archive": "https://x/a.zip", "cmd": "./bin\\a", "args": ["acp"] });
        let found = offer(agent(json!({
            "binary": { "linux-x86_64": archive },
            "npx": { "package": "@x/a@1" },
        })))
        .unwrap();
        assert!(!found.needs_node() && !found.is_checked());
        assert_eq!(found.arguments, ["acp"]);
        let Source::Archive { program, .. } = found.source else {
            panic!("not an archive");
        };
        assert_eq!(program, Path::new("bin/a"));

        let found = offer(agent(json!({
            "binary": { "darwin-aarch64": archive },
            "npx": { "package": "@x/a@1", "env": { "A": "1" } },
        })))
        .unwrap();
        assert!(found.needs_node() && found.is_checked());
        assert_eq!(found.environment["A"], "1");
        let uv = offer(agent(
            json!({ "uvx": { "package": "fast-agent-acp==0.10.66", "args": ["-x"] } }),
        ))
        .unwrap();
        assert!(uv.needs_uv() && !uv.needs_node());
        assert_eq!(uv.arguments, ["-x"]);
        for strange in ["-e", "../a", "https://a", "a b", "a;b"] {
            assert_eq!(
                offer(agent(json!({ "uvx": { "package": strange } }))),
                None,
                "{strange}"
            );
        }
    }

    #[test]
    fn refuses_what_leads_elsewhere() {
        for (url, program) in [
            ("http://x/a.zip", "a"),
            ("https://x/a.zip", "../a"),
            ("https://x/a.zip", "/bin/a"),
            ("https://x/a.zip", "C:\\a"),
        ] {
            let archive = json!({ "archive": url, "cmd": program });
            let found = offer(agent(json!({ "binary": { "linux-x86_64": archive } })));
            assert_eq!(found, None, "{url} {program}");
        }
        for package in ["--global", "../a", "a/b", "https://x/a.tgz", "@x/a/b", ""] {
            let found = offer(agent(json!({ "npx": { "package": package } })));
            assert_eq!(found, None, "{package}");
        }
        for (name, value) in [("id", ".."), ("id", "a/b"), ("version", ""), ("id", "con:")] {
            let mut agent = agent(json!({ "npx": { "package": "a@1" } }));
            agent[name] = value.into();
            assert_eq!(offer(agent), None, "{value}");
        }
    }

    #[test]
    fn finds_the_program_of_a_package() {
        let files = tempfile::tempdir().unwrap();
        let folder = files.path().join("node_modules/@x/tool");
        fs::create_dir_all(folder.join("dist")).unwrap();
        fs::write(folder.join("dist/cli"), "#!/usr/bin/env node\n").unwrap();
        fs::write(folder.join("native"), b"\x7fELF").unwrap();
        for (programs, expected, is_script) in [
            (json!("./dist/cli"), "dist/cli", true),
            (
                json!({ "a": "native", "tool": "dist/cli" }),
                "dist/cli",
                true,
            ),
            (json!({ "other": "native" }), "native", false),
        ] {
            let description = json!({ "bin": programs }).to_string();
            fs::write(folder.join("package.json"), description).unwrap();
            let found = find_script("@x/tool@1.2.3", files.path()).unwrap();
            let expected = Path::new("node_modules/@x/tool").join(expected);
            assert_eq!(found, (expected, is_script));
        }
    }

    #[test]
    fn lists_starts_and_removes() {
        let root = tempfile::tempdir().unwrap();
        let toolbox = Toolbox::new(root.path().into());
        assert_eq!(toolbox.agents(), []);
        let folder = root.path().join("agents/a");
        fs::create_dir_all(folder.join("1")).unwrap();
        let installed = InstalledAgent {
            id: "a".into(),
            name: "A".into(),
            version: "1".into(),
            start: "run".into(),
            is_script: false,
            arguments: vec!["acp".into()],
            environment: BTreeMap::new(),
        };
        fs::write(
            folder.join("agent.json"),
            serde_json::to_vec(&installed).unwrap(),
        )
        .unwrap();
        assert_eq!(toolbox.agents(), std::slice::from_ref(&installed));
        assert!(toolbox.launch(&installed).is_err());
        let mut plain = tempfile::tempfile().unwrap();
        io::copy(&mut &b"#!/bin/sh\n"[..], &mut plain).unwrap();
        unpack_agent(&mut plain, &folder.join("1"), Path::new("run")).unwrap();
        let launch = toolbox.launch(&installed).unwrap();
        assert_eq!(launch.program, folder.join("1/run"));
        assert!(toolbox.remove_agent("..").is_err());
        toolbox.remove_agent("a").unwrap();
        assert_eq!(toolbox.agents(), []);
    }
}

#[cfg(test)]
mod uv_tests {
    use super::*;

    #[test]
    fn the_program_of_a_package_is_its_name() {
        assert_eq!(uv_command("fast-agent-acp==0.10.66"), "fast-agent-acp");
        assert_eq!(uv_command("minion-code@0.1.44"), "minion-code");
        assert_eq!(uv_command("plain"), "plain");
    }
}

#[cfg(test)]
mod uv_download_tests {
    use super::*;

    /// Installs an agent made in Python from the real registry, with a uv
    /// that Ream downloads. Large: uv, Python and the packages.
    #[test]
    #[ignore = "downloads uv, Python and an agent"]
    fn an_agent_in_python_installs_and_has_its_program() {
        let offer = offers()
            .unwrap()
            .into_iter()
            .find(Offer::needs_uv)
            .expect("an agent that uv installs");
        let root = tempfile::tempdir().unwrap();
        let toolbox = Toolbox::new(root.path().to_path_buf());
        toolbox.install_agent(&offer, &Progress::default()).unwrap();
        let description = root
            .path()
            .join("agents")
            .join(&offer.id)
            .join("agent.json");
        let installed: InstalledAgent =
            serde_json::from_slice(&fs::read(description).unwrap()).unwrap();
        let launch = toolbox.launch(&installed).unwrap();
        assert!(launch.program.is_file(), "{}", launch.program.display());
    }
}
