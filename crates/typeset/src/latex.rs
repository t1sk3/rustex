//! Builds LaTeX documents with an installed LaTeX or with Tectonic. Both repeat
//! the compiler and bibliography tools as often as needed.

use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{self, Read as _, Seek as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context as _, Result};

pub use crate::process::Cancel;
use crate::{
    Output, Place, Problem, Spot, Target,
    mirror::Mirror,
    process::run,
    sandbox::{self, Places, Strength},
    synctex::Links,
};

/// What builds the documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Engine {
    /// An installed LaTeX, such as TeX Live. Its programs are in this folder,
    /// or else on the `PATH`.
    Latexmk(Option<PathBuf>),
    /// The program of this name. It downloads the packages it needs, but not
    /// Biber, which must fit them.
    Tectonic {
        program: PathBuf,
        biber: Option<PathBuf>,
    },
}

/// Builds one LaTeX document. Intermediate files stay out of the project and
/// are kept between builds, which makes later builds faster.
pub struct Builder {
    main: PathBuf,
    /// The project folder, with links resolved.
    root: PathBuf,
    /// The project with the unsaved text of open documents, when there is
    /// any. Also keeps two builds from using it at the same time.
    mirror: Mutex<Option<Mirror>>,
    /// Also keeps two builds from using the folder at the same time.
    build_dir: Mutex<tempfile::TempDir>,
    /// The last good PDF with its SyncTeX data. Kept apart, so that jumping
    /// neither waits for a build nor sees half of one.
    shown: Mutex<tempfile::TempDir>,
    has_failed: AtomicBool,
    /// What the last error asked for, if the document does not say it itself.
    needed: Mutex<Option<Program>>,
    /// Folders with fonts of the project.
    fonts: Vec<PathBuf>,
    trust: Mutex<Trust>,
    /// The next build runs even if no file changed, when latexmk would do
    /// nothing: the trust changed, or the user asked for it.
    must_run: AtomicBool,
    /// Builds run in a sandbox of the system, where there is one.
    sandboxed: AtomicBool,
    /// For a text without a file: where it pretends to be, and the folder its
    /// text is written into before each build, as LaTeX only reads files.
    unsaved: Option<(PathBuf, tempfile::TempDir)>,
}

/// What a build may let the document do, which all mean that it can reach
/// beyond its project on this computer. None is allowed unless the user says
/// so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Trust {
    /// Packages such as minted run programs through `\write18`.
    pub shell_escape: bool,
    /// The project's `latexmkrc`, which is a Perl program, and its
    /// `biber.conf`, which can send Biber's output anywhere.
    pub latexmkrc: bool,
    /// LuaLaTeX, whose Lua can read and write any file of the user, also
    /// without shell escape, and Tectonic, which writes the files that a
    /// document opens wherever their names point.
    pub lualatex: bool,
    /// The build may read the user's files outside the project, such as a
    /// picture elsewhere in the home folder, as in the user's own projects.
    /// It still writes only into the project and TeX's caches.
    pub reads_home: bool,
}

impl Trust {
    pub fn is_any(self) -> bool {
        self.shell_escape || self.latexmkrc || self.lualatex
    }
}

/// The program that turns LaTeX into PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Program {
    Pdf,
    Xe,
    Lua,
}

impl Program {
    fn named(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "pdflatex" => Some(Self::Pdf),
            "xelatex" => Some(Self::Xe),
            "lualatex" => Some(Self::Lua),
            _ => None,
        }
    }

    fn option(self) -> &'static str {
        match self {
            Self::Pdf => "-pdf",
            Self::Xe => "-pdfxe",
            Self::Lua => "-pdflua",
        }
    }
}

impl Builder {
    /// `root` is the project folder, whose fonts can be used.
    pub fn new(root: &Path, main: &Path) -> Result<Self> {
        let mut fonts: Vec<_> = [Some(root), main.parent()]
            .into_iter()
            .flatten()
            .map(|it| it.join(crate::fonts::FOLDER))
            .collect();
        fonts.dedup();
        // The main file may be outside of the project, as a file opened alone.
        let root = Some(root)
            .filter(|it| main.starts_with(it))
            .or(main.parent())
            .unwrap_or(root);
        Ok(Self {
            main: main.to_path_buf(),
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
            mirror: Mutex::default(),
            build_dir: Mutex::new(crate::scratch::new_folder("latex-")?),
            shown: Mutex::new(crate::scratch::new_folder("shown-")?),
            has_failed: AtomicBool::new(false),
            needed: Mutex::default(),
            fonts,
            trust: Mutex::default(),
            must_run: AtomicBool::new(false),
            sandboxed: AtomicBool::new(true),
            unsaved: None,
        })
    }

    /// Builds a text without a file, which pretends to be at `place`, such as
    /// `/untitled-2.tex`. Problems and jumps name that place.
    pub fn unsaved(place: &Path) -> Result<Self> {
        let scratch = crate::scratch::new_folder("unsaved-")?;
        let name = place.file_name().context("the place has no name")?;
        let main = scratch.path().join(name);
        fs::write(&main, "")?;
        let mut builder = Self::new(scratch.path(), &main)?;
        builder.unsaved = Some((place.to_path_buf(), scratch));
        Ok(builder)
    }

    /// What the following builds may let the document do.
    pub fn set_trust(&self, trust: Trust) {
        let old = std::mem::replace(&mut *self.trust.lock().expect("trust lock"), trust);
        if old != trust {
            self.must_run();
        }
    }

    /// Makes the next build run LaTeX even if no file changed.
    pub fn must_run(&self) {
        self.must_run.store(true, Ordering::Relaxed);
    }

    /// Whether builds run in a sandbox of the system, where there is one,
    /// as they do unless this turns it off.
    pub fn set_sandboxed(&self, sandboxed: bool) {
        self.sandboxed.store(sandboxed, Ordering::Relaxed);
    }

    pub fn is_unsaved(&self) -> bool {
        self.unsaved.is_some()
    }

    /// Builds with the text of open documents, saved or not: in a mirror of
    /// the project if any of them in it is unsaved.
    pub fn build_open(
        &self,
        engine: &Engine,
        open: &[(PathBuf, String)],
        cancel: &Cancel,
    ) -> Result<Option<Output>> {
        if let Some((place, _)) = &self.unsaved {
            let text = open.iter().find(|(path, _)| path == place);
            fs::write(&self.main, text.map_or("", |(_, text)| text.as_str()))?;
            return self.build(engine, cancel);
        }
        let unsaved: HashMap<PathBuf, &str> = open
            .iter()
            .filter_map(|(path, text)| {
                let inside = path.strip_prefix(&self.root).ok()?;
                let disk = fs::read(path).ok()?;
                (disk != text.as_bytes()).then(|| (inside.to_path_buf(), text.as_str()))
            })
            .collect();
        if unsaved.is_empty() {
            return self.build(engine, cancel);
        }
        let mut mirror = self.mirror.lock().expect("mirror lock");
        if mirror.is_none() {
            *mirror = Some(Mirror::new()?);
        }
        let mirror = mirror.as_mut().expect("made above");
        mirror.update(&self.root, &unsaved)?;
        let main = self.main.strip_prefix(&self.root)?;
        let output = self.build_at(&mirror.path().join(main), engine, cancel)?;
        Ok(output.map(|mut output| {
            for problem in &mut output.problems {
                if let Some(place) = &mut problem.place
                    && let Some(real) = mirror.to_project(&place.file, &self.root)
                {
                    place.file = real;
                }
            }
            output
        }))
    }

    /// Builds the saved files. Returns `None` if cancelled.
    pub fn build(&self, engine: &Engine, cancel: &Cancel) -> Result<Option<Output>> {
        self.build_at(&self.main, engine, cancel)
    }

    /// Builds `main`, which is the main file or its copy in the mirror.
    fn build_at(&self, main: &Path, engine: &Engine, cancel: &Cancel) -> Result<Option<Output>> {
        let source = fs::read_to_string(main)?;
        let chosen = chosen_program(&source);
        let mut program = chosen
            .or(*self.needed.lock().expect("program lock"))
            .or_else(|| configured_program(self.main.parent()?))
            .unwrap_or(Program::Pdf);
        loop {
            let output = self.build_with(main, engine, program, cancel)?;
            let failed = output.as_ref().filter(|it| it.pdf.is_none());
            let log = failed.and_then(|it| it.log.as_deref());
            // Many documents need a certain program without saying which one.
            let needed = log.and_then(|log| needed_program(log, program));
            match needed {
                Some(needed) if chosen.is_none() && matches!(engine, Engine::Latexmk(_)) => {
                    *self.needed.lock().expect("program lock") = Some(needed);
                    program = needed;
                }
                _ => return Ok(output),
            }
        }
    }

    fn build_with(
        &self,
        main: &Path,
        engine: &Engine,
        program: Program,
        cancel: &Cancel,
    ) -> Result<Option<Output>> {
        let build_dir = self.build_dir.lock().expect("build folder lock");
        let folder = main.parent().context("the file has no folder")?;
        let name = main.file_name().context("the file has no name")?;
        let mut console = tempfile::tempfile()?;
        let trust = *self.trust.lock().expect("trust lock");
        // The one place that every way to LuaLaTeX passes: the comment, the
        // latexmkrc and an error that asks for it. Tectonic has no Lua, but
        // nothing keeps its \openout in the project, and a project can ask
        // for it by its version.
        let writes_anywhere = match engine {
            Engine::Latexmk(_) => program == Program::Lua,
            Engine::Tectonic { .. } => true,
        };
        // A name starting with a dash must not be read as an option.
        let input = Path::new(".").join(name);
        let temporary = build_dir.path().join("tmp");
        fs::create_dir_all(&temporary)?;
        let mut places = Places {
            reads_home: trust.reads_home,
            write: vec![
                self.root.clone(),
                folder.to_path_buf(),
                build_dir.path().to_path_buf(),
            ],
            read: self.fonts.clone(),
            network: false,
        };
        places.read.extend(user_fonts());
        let executable = match engine {
            Engine::Latexmk(Some(programs)) => programs.join("latexmk").into_os_string(),
            Engine::Latexmk(None) => "latexmk".into(),
            Engine::Tectonic { program, .. } => program.clone().into_os_string(),
        };
        match engine {
            Engine::Latexmk(programs) => {
                let tex = tex_places(programs.as_deref());
                places.read.extend(tex.read);
                places.write.extend(tex.write);
                places.read.extend(programs.clone());
            }
            Engine::Tectonic { program, biber } => {
                places.read.extend(program.parent().map(Path::to_path_buf));
                places.read.extend(
                    biber
                        .as_deref()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf),
                );
                places.write.extend(tectonic_cache());
                // It downloads its packages.
                places.network = true;
            }
        }
        // Programs that the user lets the document run, such as Pygments
        // for minted, may live anywhere in the home folder.
        let unconfined = !self.sandboxed.load(Ordering::Relaxed);
        let (mut command, sandbox) = if unconfined || trust.shell_escape || trust.latexmkrc {
            (Command::new(&executable), Strength::None)
        } else {
            sandbox::command(&executable, &places)
        };
        // Allowed without asking where the sandbox keeps the document from
        // what it could reach: the files, and for Lua, which can open
        // connections, the network.
        let needed = match engine {
            Engine::Latexmk(_) => Strength::Full,
            Engine::Tectonic { .. } => Strength::Files,
        };
        if writes_anywhere && !trust.lualatex && sandbox < needed {
            return Ok(Some(not_allowed(engine)));
        }
        let must_run = self.must_run.swap(false, Ordering::Relaxed);
        command.envs(["TMPDIR", "TMP", "TEMP"].map(|it| (it, &temporary)));
        match engine {
            Engine::Latexmk(programs) => {
                if let Some(programs) = programs {
                    // latexmk looks for the others there.
                    command.env("PATH", ream_toolchain::with_path(programs));
                }
                // A project's latexmkrc is a Perl program, and shell escape
                // lets a document run commands. Opening a file must not do
                // either, unless the user allowed it.
                if !trust.latexmkrc {
                    command.arg("-norc");
                }
                command.arg(if trust.shell_escape {
                    "-latexoption=-shell-escape"
                } else {
                    "-latexoption=-no-shell-escape"
                });
                // Biber reads a biber.conf from the project folder, which can
                // name any file for its output.
                if !trust.latexmkrc {
                    command.args(["-e", "$biber = 'biber --noconf %O %S'"]);
                }
                command
                    .args(["-interaction=nonstopmode", "-file-line-error", "-synctex=1"])
                    .arg(program.option())
                    .arg(format!("-outdir={}", build_dir.path().display()))
                    // It would repeat an error as long as the text is the same,
                    // even if the missing package has been installed, and not
                    // build again when only what is allowed changed.
                    .args((must_run || self.has_failed.load(Ordering::Relaxed)).then_some("-g"))
                    // Do not break log lines after 79 characters.
                    .env("max_print_line", "10000")
                    // TeX writes only below the folder it builds in and the
                    // build folder, whatever the configuration of TeX says.
                    // A setting for one program would come before this one.
                    .envs(OPENOUT.iter().map(|it| (*it, "p")));
            }
            Engine::Tectonic { biber, .. } => {
                if let Some(folder) = biber.as_deref().and_then(Path::parent) {
                    command.env("PATH", ream_toolchain::with_path(folder));
                }
                command.args(["-X", "compile", "--synctex", "--keep-logs"]);
                // Its other unsafe features go with shell escape.
                command.args(if trust.shell_escape {
                    &["-Z", "shell-escape"][..]
                } else {
                    &["--untrusted"][..]
                });
                command.arg("--outdir").arg(build_dir.path());
            }
        }
        command
            .envs(self.font_settings(build_dir.path())?)
            .arg(input)
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(console.try_clone()?)
            .stderr(console.try_clone()?);
        let Some(success) = run(&mut command, "LaTeX", cancel)? else {
            // The build that replaces this one has to do it.
            if must_run {
                self.must_run();
            }
            return Ok(None);
        };
        self.has_failed.store(!success, Ordering::Relaxed);

        let stem = build_dir.path().join(name);
        let log = fs::read(stem.with_extension("log")).unwrap_or_default();
        let mut log = String::from_utf8_lossy(&log).into_owned();
        let bibliography = fs::read(stem.with_extension("blg")).ok();
        let bibliography = bibliography.map(|it| String::from_utf8_lossy(&it).into_owned());
        console.rewind()?;
        let mut printed = Vec::new();
        console.read_to_end(&mut printed)?;
        let printed = String::from_utf8_lossy(&printed).into_owned();
        let mut problems = match engine {
            Engine::Latexmk(_) => parse_log(&log),
            Engine::Tectonic { biber, .. } => {
                let mut problems = parse_tectonic(&printed, &log, biber.is_some());
                if program == Program::Lua {
                    problems.push(Problem {
                        is_error: false,
                        message: tr!("Tectonic cannot run LuaLaTeX and used XeLaTeX").into(),
                        hints: vec!["install TeX Live to use LuaLaTeX".into()],
                        place: None,
                    });
                }
                problems
            }
        };
        if !success && !problems.iter().any(|problem| problem.is_error) {
            log = format!("{log}\n{printed}");
            let last = printed.lines().rfind(|line| !line.trim().is_empty());
            problems.insert(
                0,
                Problem {
                    is_error: true,
                    message: last.unwrap_or("LaTeX failed").trim().to_string(),
                    hints: Vec::new(),
                    place: None,
                },
            );
        }
        let pdf = if success {
            let pdf = stem.with_extension("pdf");
            let shown = self.shown.lock().expect("shown folder lock");
            fs::copy(&pdf, shown.path().join(SHOWN)).context("LaTeX produced no PDF")?;
            let synctex = shown.path().join(SHOWN).with_extension("synctex.gz");
            fs::copy(stem.with_extension("synctex.gz"), synctex).ok();
            Some(fs::read(pdf)?)
        } else {
            None
        };
        Ok(Some(Output {
            pdf,
            problems,
            log: Some(log),
            bibliography,
            console: Some(printed),
        }))
    }
}

impl Builder {
    /// Lets LaTeX find the fonts of the project.
    fn font_settings(&self, build_dir: &Path) -> Result<Vec<(&'static str, OsString)>> {
        // These would mean something else in a list of folders.
        let is_plain = |it: &&PathBuf| {
            let path = it.to_string_lossy();
            it.is_dir() && !path.contains([',', ';', '{', '}', '$', '"'])
        };
        let folders: Vec<_> = self.fonts.iter().filter(is_plain).collect();
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        let separator = if cfg!(windows) { ";" } else { ":" };
        let mut by_file = OsString::new();
        let mut by_name = OsString::new();
        for folder in &folders {
            // Two slashes include the folders below. The separator at the end
            // adds the usual places.
            by_file.push(folder);
            by_file.push("//");
            by_file.push(separator);
            by_name.push(folder);
            by_name.push("//");
            by_name.push(separator);
        }
        if let Some(others) = env::var_os("OSFONTDIR") {
            by_name.push(others);
        }
        let mut settings = vec![
            ("OPENTYPEFONTS", by_file.clone()),
            ("TTFONTS", by_file),
            ("OSFONTDIR", by_name),
        ];
        // XeLaTeX asks the system for fonts by name. Windows and macOS offer no
        // way to add some for one program only.
        if cfg!(target_os = "linux") {
            let escape = |path: &Path| {
                let path = path.to_string_lossy();
                path.replace('&', "&amp;").replace('<', "&lt;")
            };
            let usual = env::var_os("FONTCONFIG_FILE").map(PathBuf::from);
            let usual = usual.unwrap_or("/etc/fonts/fonts.conf".into());
            let mut text = format!(
                "<?xml version=\"1.0\"?>\n<fontconfig>\n\
                 <include ignore_missing=\"yes\">{}</include>\n",
                escape(&usual)
            );
            for folder in folders {
                text += &format!("<dir>{}</dir>\n", escape(folder));
            }
            text += "</fontconfig>\n";
            let file = build_dir.join("ream-fonts.conf");
            fs::write(&file, text)?;
            settings.push(("FONTCONFIG_FILE", file.into()));
        }
        Ok(settings)
    }
}

const SHOWN: &str = "shown.pdf";

/// The setting of TeX Live that allows writing files anywhere, and its forms
/// for single programs, which win over it.
const OPENOUT: &[&str] = &[
    "openout_any",
    "openout_any_pdftex",
    "openout_any.pdftex",
    "openout_any_pdflatex",
    "openout_any.pdflatex",
    "openout_any_xetex",
    "openout_any.xetex",
    "openout_any_xelatex",
    "openout_any.xelatex",
    "openout_any_luatex",
    "openout_any.luatex",
    "openout_any_luahbtex",
    "openout_any.luahbtex",
    "openout_any_lualatex",
    "openout_any.lualatex",
    "openout_any_latex",
    "openout_any.latex",
    "openout_any_bibtex",
    "openout_any.bibtex",
    "openout_any_bibtex8",
    "openout_any.bibtex8",
];

/// Instead of a build: LuaLaTeX or Tectonic would have run, and neither
/// is allowed. Nothing ran.
/// Where TeX keeps itself, its packages and its caches, as TeX's own
/// `kpsewhich` says: to read, and its caches to write. Asked once for each
/// installation.
fn tex_places(programs: Option<&Path>) -> Places {
    static KNOWN: Mutex<Option<HashMap<Option<PathBuf>, Places>>> = Mutex::new(None);
    let key = programs.map(Path::to_path_buf);
    let mut known = KNOWN.lock().expect("TeX places lock");
    let known = known.get_or_insert_default();
    if let Some(places) = known.get(&key) {
        return places.clone();
    }
    let ask = |vars: &str| -> Vec<PathBuf> {
        let mut command = match programs {
            Some(programs) => {
                let mut command = ream_toolchain::hidden(programs.join("kpsewhich"));
                command.env("PATH", ream_toolchain::with_path(programs));
                command
            }
            None => ream_toolchain::hidden("kpsewhich"),
        };
        let output = command
            .arg(format!("-expand-var={vars}"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        output.map_or_else(
            |_| Vec::new(),
            |it| tex_folders(&String::from_utf8_lossy(&it.stdout)),
        )
    };
    let read = "$SELFAUTOPARENT\n$TEXMFHOME\n$TEXMFLOCAL\n$TEXMFDIST\n$TEXMFSYSCONFIG";
    let write = "$TEXMFVAR\n$TEXMFCONFIG\n$TEXMFCACHE";
    let places = Places {
        read: ask(read),
        write: ask(write),
        ..Places::default()
    };
    // A cache that is not there yet must be there to be allowed.
    for folder in &places.write {
        fs::create_dir_all(folder).ok();
    }
    known.insert(key, places.clone());
    places
}

/// The folders in what `kpsewhich` printed: lists with `:`, `;` or `,`,
/// braces, `!!` and `//` in front of or after them.
fn tex_folders(printed: &str) -> Vec<PathBuf> {
    let separators: &[char] = if cfg!(windows) {
        &['\n', ';', ',', '{', '}']
    } else {
        &['\n', ':', ';', ',', '{', '}']
    };
    let mut folders: Vec<_> = printed
        .split(separators)
        .map(|it| it.trim().trim_start_matches("!!").trim_end_matches('/'))
        .filter(|it| !it.is_empty() && !it.contains('$'))
        .map(PathBuf::from)
        .filter(|it| it.is_absolute())
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

/// Where the user's own fonts are, which XeLaTeX and LuaLaTeX may use, and
/// fontconfig's settings and cache.
fn user_fonts() -> Vec<PathBuf> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    [
        ".fonts",
        ".local/share/fonts",
        ".config/fontconfig",
        ".cache/fontconfig",
        "Library/Fonts",
    ]
    .iter()
    .map(|it| home.join(it))
    .collect()
}

/// Where Tectonic keeps the packages it downloaded.
fn tectonic_cache() -> Option<PathBuf> {
    if let Some(folder) = env::var_os("TECTONIC_CACHE_DIR") {
        return Some(PathBuf::from(folder));
    }
    let home = PathBuf::from(env::var_os("HOME")?);
    let cache = if cfg!(target_os = "macos") {
        home.join("Library/Caches/Tectonic")
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"))
            .join("tectonic")
    };
    fs::create_dir_all(&cache).ok();
    Some(cache)
}

fn not_allowed(engine: &Engine) -> Output {
    let (message, hint) = match engine {
        Engine::Latexmk(_) => (
            tr!("LuaLaTeX is not allowed for this project"),
            tr!(
                "LuaLaTeX lets a document read and write any of your files. If you trust this \
                 project, allow it in Settings → Running programs."
            ),
        ),
        Engine::Tectonic { .. } => (
            tr!("Tectonic is not allowed for this project"),
            tr!(
                "Tectonic lets a document write any of your files. If you trust this project, \
                 allow it in Settings → Running programs. Otherwise an installed LaTeX, such as \
                 TeX Live, builds it, unless the project asks for a version of Tectonic under \
                 Tools → Versions for This Project…."
            ),
        ),
    };
    let problem = Problem {
        is_error: true,
        message: message.into(),
        hints: vec![hint.into()],
        place: None,
    };
    Output {
        pdf: None,
        problems: vec![problem],
        log: None,
        bibliography: None,
        console: None,
    }
}

impl Builder {
    /// What is at a point of the last good document.
    pub fn target_at(&self, spot: Spot) -> Result<Option<Target>> {
        let links = self.links()?;
        let Some((file, line)) = links.source_at(spot) else {
            return Ok(None);
        };
        Ok(Some(Target::Source(Place {
            file: self.resolve(file)?,
            line,
            range: None,
        })))
    }

    /// Where a line, counted from 1, ended up in the last good document.
    pub fn spot_of(&self, file: &Path, line: usize) -> Result<Option<Spot>> {
        let is_file = |path: &Path| self.resolve(path).is_ok_and(|path| path == file);
        Ok(self.links()?.spot_of(is_file, line))
    }

    /// Files are recorded as `/folder/./main.tex`. A text without a file is
    /// named by its place.
    fn resolve(&self, file: &Path) -> io::Result<PathBuf> {
        let folder = self.main.parent().unwrap_or(Path::new("."));
        let real = folder.join(file).canonicalize()?;
        // A build from the mirror names the files there.
        let mirror = self.mirror.lock().expect("mirror lock");
        if let Some(real) = mirror
            .as_ref()
            .and_then(|it| it.to_project(&real, &self.root))
        {
            return Ok(real);
        }
        match &self.unsaved {
            Some((place, _)) if self.main.canonicalize().is_ok_and(|main| main == real) => {
                Ok(place.clone())
            }
            _ => Ok(real),
        }
    }

    fn links(&self) -> Result<Links> {
        let shown = self.shown.lock().expect("shown folder lock");
        Links::read(&shown.path().join(SHOWN).with_extension("synctex.gz"))
    }
}

/// Honours `% !TEX program = xelatex`, as most LaTeX editors do.
fn chosen_program(source: &str) -> Option<Program> {
    Program::named(magic_comment(source, &["program", "ts-program"])?)
}

/// The program that latexmk's settings in the project ask for. They are a
/// program themselves, so they are only looked at and never run.
fn configured_program(folder: &Path) -> Option<Program> {
    let settings = [".latexmkrc", "latexmkrc"];
    let text = settings
        .iter()
        .find_map(|name| fs::read_to_string(folder.join(name)).ok())?;
    text.lines().rev().find_map(|line| {
        let (name, value) = line.trim().strip_prefix('$')?.split_once('=')?;
        let value = value.trim_matches(|it: char| it.is_whitespace() || "'\";".contains(it));
        match (name.trim(), value.split_whitespace().next()?) {
            ("pdf_mode", "1") => Some(Program::Pdf),
            ("pdf_mode", "4") => Some(Program::Lua),
            ("pdf_mode", "5") => Some(Program::Xe),
            // Some replace the usual program by another one.
            ("pdflatex", program) => Program::named(program),
            _ => None,
        }
    })
}

/// Another program than the `used` one, if an error in the log asks for it.
fn needed_program(log: &str, used: Program) -> Option<Program> {
    let lines: Vec<_> = log.lines().collect();
    lines.iter().enumerate().find_map(|(index, line)| {
        let line = line.to_lowercase();
        let has_xe = line.contains("xetex") || line.contains("xelatex");
        let has_lua = ["luatex", "lualatex", "lua(hb)(la)tex"]
            .iter()
            .any(|it| line.contains(it));
        let is_error = line.contains("error:") || line.contains(" is required");
        let needed = if is_error && (has_xe || line.contains("cannot be run with pdftex")) {
            // Where both would do, it is the faster one.
            Program::Xe
        } else if is_error && has_lua {
            Program::Lua
        } else if line.ends_with("undefined control sequence.") {
            let next = lines.get(index + 1)?.to_lowercase();
            if next.contains("\\luatexversion") || next.contains("\\directlua") {
                Program::Lua
            } else if next.contains("\\xetex") {
                Program::Xe
            } else {
                return None;
            }
        } else {
            return None;
        };
        // LuaLaTeX is the last resort, so this ends.
        let is_new = match used {
            Program::Pdf => true,
            Program::Xe => needed == Program::Lua,
            Program::Lua => false,
        };
        is_new.then_some(needed)
    })
}

/// The main file named by `% !TEX root = ../thesis.tex`, relative to the file.
pub fn root_comment(source: &str) -> Option<&str> {
    magic_comment(source, &["root"])
}

fn magic_comment<'a>(source: &'a str, keys: &[&str]) -> Option<&'a str> {
    source.lines().take(20).find_map(|line| {
        let comment = line.trim().strip_prefix('%')?.trim();
        let (key, value) = comment.split_once('=')?;
        let key = key.to_ascii_lowercase();
        let mut words = key.split_whitespace();
        (words.next()? == "!tex" && keys.contains(&words.next()?)).then(|| value.trim())
    })
}

/// Tectonic stops at the first error and reports it on the console.
fn needs_biber_message() -> &'static str {
    tr!("The bibliography needs Biber in the version that fits Tectonic")
}

/// Whether the message says that Biber is missing or does not fit.
pub fn needs_biber(message: &str) -> bool {
    message == needs_biber_message()
}

fn parse_tectonic(console: &str, log: &str, has_biber: bool) -> Vec<Problem> {
    let log = join_broken_lines(log);
    let mut problems: Vec<Problem> = Vec::new();
    for line in console.lines() {
        let Some(error) = line.strip_prefix("error: ") else {
            continue;
        };
        let (place, message) = match file_line_error(error) {
            Some((place, message)) => (Some(place), message),
            None => (None, error),
        };
        // General remarks that follow the real reason.
        let is_remark = message.contains("something bad happened inside")
            || message.contains("engine had an unrecoverable error");
        if is_remark && !problems.is_empty() {
            continue;
        }
        let mut message = message.to_string();
        if message.starts_with("can't open path") && message.contains("\".bcf") {
            message = tr!("Tectonic cannot use Biber if the file name has spaces").into();
        }
        if message == "Undefined control sequence"
            && let Some((_, rest)) = log.split_once("! Undefined control sequence.\n")
            && let Some(command) = undefined_command(rest.lines().next())
        {
            message = tr!("Undefined command {command}", command = command);
        }
        problems.push(Problem {
            is_error: true,
            message,
            hints: Vec::new(),
            place,
        });
    }
    if let Some((_, biber)) = console.split_once("Running external tool biber")
        && !problems.is_empty()
    {
        // These only say that Biber failed and repeat its output.
        let is_remark = |it: &Problem| {
            it.message.contains("external tool") || it.message.starts_with("its stderr was")
        };
        problems.retain(|it| !is_remark(it));
        if let Some(library) = missing_library(biber) {
            let package = match library {
                "libcrypt.so.1" => "libxcrypt-compat",
                "libnsl.so.1" => "libnsl",
                _ => "",
            };
            let hint = format!("on Fedora, RHEL and Arch Linux, install the package {package}");
            problems.push(Problem {
                is_error: true,
                message: tr!(
                    "Biber needs {library}, which is not on this system",
                    library = library
                ),
                hints: (!package.is_empty()).then_some(hint).into_iter().collect(),
                place: None,
            });
        } else {
            let reasons: Vec<_> = biber
                .lines()
                .filter_map(|line| line.trim().strip_prefix("ERROR - "))
                .collect();
            let is_unfit = reasons
                .iter()
                .any(|it| it.contains("biblatex control file version"));
            let reasons = match reasons.as_slice() {
                _ if is_unfit && !has_biber => vec![needs_biber_message()],
                [] if !problems.is_empty() => Vec::new(),
                [] if has_biber => vec![tr!("Biber failed to make the bibliography")],
                [] => vec![needs_biber_message()],
                _ => reasons,
            };
            problems.extend(reasons.into_iter().map(|reason| Problem {
                is_error: true,
                message: reason.into(),
                hints: Vec::new(),
                place: None,
            }));
        }
    }
    problems.extend(parse_log(&log).into_iter().filter(|it| !it.is_error));
    problems
}

/// What the system says if it cannot start a program for lack of a library.
fn missing_library(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("error while loading shared libraries: ")?;
    Some(rest.split_once(':')?.0)
}

/// Undoes TeX's habit of breaking lines after 79 characters.
fn join_broken_lines(log: &str) -> String {
    let mut joined = String::with_capacity(log.len());
    for line in log.lines() {
        joined.push_str(line);
        if line.chars().count() != 79 {
            joined.push('\n');
        }
    }
    joined
}

/// TeX breaks the source line at the spot it could not handle.
fn undefined_command(source_line: Option<&str>) -> Option<&str> {
    let line = source_line?.strip_prefix("l.")?;
    Some(line[line.rfind('\\')?..].trim())
}

fn parse_log(log: &str) -> Vec<Problem> {
    let mut problems: Vec<Problem> = Vec::new();
    let mut lines = log.lines().peekable();
    while let Some(line) = lines.next() {
        let problem = if let Some((place, message)) = file_line_error(line) {
            let mut message = message.to_string();
            if message == "Undefined control sequence."
                && let Some(command) = undefined_command(lines.peek().copied())
            {
                message = tr!("Undefined command {command}", command = command);
            }
            Problem {
                is_error: true,
                message,
                hints: Vec::new(),
                place: Some(place),
            }
        } else if let Some(message) = line.strip_prefix("! ") {
            // Follow-up to an error that was already reported.
            if message.starts_with("==>") || message.contains("Emergency stop") {
                continue;
            }
            Problem {
                is_error: true,
                message: message.to_string(),
                hints: Vec::new(),
                place: None,
            }
        } else if let Some(message) = warning(line) {
            Problem {
                is_error: false,
                message: message.to_string(),
                hints: Vec::new(),
                place: None,
            }
        } else {
            continue;
        };
        let mut problem = problem;
        if let Some(rest) = continuation(&problem.message, &mut lines) {
            problem.message = format!("{} {rest}", problem.message.trim_end());
            if let Some(font) = crate::missing_font(&problem.message) {
                // The rest is about possible reasons.
                problem.message = format!("The font \"{font}\" cannot be found");
            }
        }
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    // Says nothing if the reason was reported.
    let is_stop = |problem: &Problem| problem.message == "Emergency stop.";
    if problems.iter().any(|it| it.is_error && !is_stop(it)) {
        problems.retain(|it| !is_stop(it));
    }
    problems.sort_by_key(|problem| !problem.is_error);
    problems
}

/// The rest of a message of a package. Its lines start with `(name)`.
fn continuation<'a>(
    message: &str,
    lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>,
) -> Option<String> {
    let (_, rest) = message.split_once("Package ")?;
    let start = format!("({})", rest.split_whitespace().next()?);
    let mut words = Vec::new();
    while let Some(line) = lines.next_if(|it| it.starts_with(&start)) {
        words.extend(line[start.len()..].split_whitespace());
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// The file of a package that is not installed, such as `multirow.sty`, if that
/// is what the message is about.
pub fn missing_file(message: &str) -> Option<&str> {
    let (_, rest) = message.split_once("LaTeX Error: File `")?;
    let (file, _) = rest.split_once("' not found")?;
    let ending = Path::new(file).extension()?.to_str()?;
    // Others are most likely files of the project.
    ["sty", "cls", "def", "ldf", "clo", "fd", "bst"]
        .contains(&ending)
        .then_some(file)
}

/// `./chapters/one.tex:12: Undefined control sequence.`
fn file_line_error(line: &str) -> Option<(Place, &str)> {
    let mut from = 0;
    // The path itself may contain colons, as in `C:/thesis.tex`.
    loop {
        let colon = from + line[from..].find(':')?;
        let rest = &line[colon + 1..];
        let path = &line[..colon];
        let has_ending = Path::new(path).extension().is_some();
        // Tectonic names a file as `\input` did, often without `.tex`.
        let is_bare = !has_ending && !path.is_empty() && !path.contains(char::is_whitespace);
        if let Some((number, message)) = rest.split_once(": ")
            && let Ok(number) = number.parse()
            && (has_ending || is_bare)
        {
            let file = path.trim_start_matches("./");
            let file = if has_ending {
                PathBuf::from(file)
            } else {
                PathBuf::from(format!("{file}.tex"))
            };
            let place = Place {
                file,
                line: number,
                range: None,
            };
            return (!message.contains("==>")).then_some((place, message.trim()));
        }
        from = colon + 1;
    }
}

fn warning(line: &str) -> Option<&str> {
    let (source, message) = line.split_once(" Warning: ")?;
    let known = source == "LaTeX" || source.starts_with("Package ") || source.starts_with("Class ");
    // We switch it off on purpose; packages that only prefer it still work.
    let ours = message.starts_with("Shell escape feature is not enabled");
    (known && !ours).then(|| message.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stops before Tectonic would start, on every system, also where only
    /// the other permissions are given.
    #[test]
    fn tectonic_does_not_start_unless_allowed() {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.tex");
        fs::write(&main, "\\documentclass{article}").unwrap();
        let engine = Engine::Tectonic {
            program: folder.path().join("no-such-tectonic"),
            biber: None,
        };
        let builder = Builder::new(folder.path(), &main).unwrap();
        for trust in [
            Trust::default(),
            Trust {
                shell_escape: true,
                latexmkrc: true,
                ..Trust::default()
            },
        ] {
            builder.set_trust(trust);
            // Where a sandbox keeps its files in, Tectonic may run, and
            // fails to start, as it is not there.
            let sandboxed = !trust.shell_escape
                && crate::sandbox::strength(true) >= crate::sandbox::Strength::Files;
            let output = builder.build(&engine, &Cancel::default());
            if sandboxed {
                // It is not there; on macOS the sandbox starts and fails.
                let refused = output
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .is_some_and(|it| {
                        it.problems
                            .first()
                            .is_some_and(|it| it.message.contains("not allowed"))
                    });
                assert!(!refused);
                continue;
            }
            let output = output.unwrap().unwrap();
            assert!(output.pdf.is_none() && output.log.is_none());
            assert!(output.problems[0].message.contains("Tectonic"));
        }
        // Allowed, it tries to start the program, which is not there; in
        // the sandbox of macOS, the sandbox starts and the build fails.
        builder.set_trust(Trust {
            lualatex: true,
            ..Trust::default()
        });
        let output = builder.build(&engine, &Cancel::default());
        assert!(output.is_err() || output.unwrap().unwrap().pdf.is_none());
    }

    #[test]
    fn reads_the_engine_comment() {
        assert_eq!(chosen_program("\\documentclass{article}"), None);
        let xe = "% !TEX program = xelatex\n";
        assert_eq!(chosen_program(xe), Some(Program::Xe));
        let lua = "%!TeX TS-program = LuaLaTeX\n";
        assert_eq!(chosen_program(lua), Some(Program::Lua));
        assert_eq!(
            root_comment("% !TEX root = ../a b.tex\n"),
            Some("../a b.tex")
        );
    }

    #[test]
    fn reads_the_settings_of_latexmk() {
        let folder = tempfile::tempdir().unwrap();
        let read = |text| {
            fs::write(folder.path().join("latexmkrc"), text).unwrap();
            configured_program(folder.path())
        };
        assert_eq!(read("$pdf_mode = 5; "), Some(Program::Xe));
        assert_eq!(read("# $pdf_mode = 5;\n$pdf_mode=4;"), Some(Program::Lua));
        let replaced = "$pdflatex = 'xelatex -synctex=1 %O %S';";
        assert_eq!(read(replaced), Some(Program::Xe));
        assert_eq!(read("$x = 1;"), None);
    }

    #[test]
    fn notices_which_program_is_needed() {
        use Program::{Lua, Pdf, Xe};
        let fontspec = "/x/fontspec.sty:101: Fatal Package fontspec Error: The fontspec package requires either XeTeX or\n(fontspec) LuaTeX.";
        assert_eq!(needed_program(fontspec, Pdf), Some(Xe));
        assert_eq!(needed_program(fontspec, Xe), None);
        let math = "a.sty:40: Package unicode-math Error: Cannot be run with pdftex!";
        assert_eq!(needed_program(math, Pdf), Some(Xe));
        let code = "a.sty:51: Package luacode Error: LuaTeX is required for this package.";
        assert_eq!(needed_program(code, Pdf), Some(Lua));
        assert_eq!(needed_program(code, Xe), Some(Lua));
        assert_eq!(needed_program(code, Lua), None);
        let usual = "Package: ifxetex 2019 ifxetex\na.tex:3: Undefined control sequence.\nl.3 \\x";
        assert_eq!(needed_program(usual, Pdf), None);
    }

    #[test]
    fn notices_missing_packages() {
        let file = |name| format!("LaTeX Error: File `{name}' not found.");
        assert_eq!(missing_file(&file("a-b.sty")), Some("a-b.sty"));
        assert_eq!(missing_file(&file("plot.png")), None);
        assert_eq!(missing_file("Undefined command \\a"), None);
    }

    #[test]
    fn notices_a_biber_that_is_missing_or_unfit() {
        let messages = |console: &str, has_biber| -> Vec<_> {
            let problems = parse_tectonic(console, "", has_biber);
            problems.into_iter().map(|it| it.message).collect()
        };
        let start = "note: Running external tool biber ...\n\
                     error: the external tool exited with an error code; its stdout was:\n";
        let end = "error: its stderr was:\nerror: the external tool exited with error code 2\n";
        let unfit = format!(
            "{start}INFO - This is Biber 2.22\n\
             ERROR - Error: Found biblatex control file version 3.8, expected version 3.11.\n{end}"
        );
        assert!(needs_biber(&messages(&unfit, false)[0]));
        assert_eq!(messages(&unfit, false).len(), 1);
        // Getting it again would not help.
        assert!(messages(&unfit, true)[0].contains("version 3.8"));
        let library = format!(
            "{start}error: its stderr was:\n\
             /x/biber: error while loading shared libraries: libcrypt.so.1: cannot open \
             shared object file: No such file or directory\n\
             error: the external tool exited with error code 127\n"
        );
        let problems = parse_tectonic(&library, "", true);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].message.contains("needs libcrypt.so.1,"));
        assert!(problems[0].hints[0].contains("libxcrypt-compat"));
        let silent = format!("{start}{end}");
        assert!(needs_biber(&messages(&silent, false)[0]));
        assert_eq!(
            messages(&silent, true),
            ["Biber failed to make the bibliography"]
        );
        let mistake = format!("{start}ERROR - Cannot find 'refs.bib'!\n{end}");
        assert_eq!(messages(&mistake, false), ["Cannot find 'refs.bib'!"]);
        assert!(messages("note: Running external tool biber ...\n", false).is_empty());
    }

    #[test]
    fn explains_spaces_that_tectonic_cannot_handle() {
        let console = "error: can't open path `\"main file\".bcf`\n";
        let problems = parse_tectonic(console, "", true);
        assert!(problems[0].message.contains("spaces"));
    }

    #[test]
    fn reads_what_tectonic_says() {
        let console = "\
note: Running TeX ...
error: parts/one.tex:2: Undefined control sequence
error: something bad happened inside XeTeX; its output follows:
error: the XeTeX engine had an unrecoverable error
";
        let warning = "LaTeX Warning: Citation `a-name-that-is-long-enough-to-break' on page 1 undefined on input line 4.";
        let log = format!(
            "{}\n{}\n! Undefined control sequence.\nl.2 Text \\wrong\n",
            &warning[..79],
            &warning[79..]
        );
        let problems = parse_tectonic(console, &log, false);
        let summary: Vec<_> = problems.iter().map(|it| it.message.as_str()).collect();
        assert_eq!(summary, ["Undefined command \\wrong", &warning[15..]]);
        assert_eq!(problems[0].place.as_ref().unwrap().line, 2);

        // As `\input{chapters/one}` named it.
        let bare = parse_tectonic(
            "error: chapters/one:2: Undefined control sequence\n",
            "",
            false,
        );
        let place = bare[0].place.as_ref().unwrap();
        assert_eq!(
            (place.file.to_str().unwrap(), place.line),
            ("chapters/one.tex", 2)
        );

        let offline = parse_tectonic("error: failed to fetch\n", "", false);
        assert_eq!(offline[0].message, "failed to fetch");
    }

    #[test]
    fn reads_problems_from_a_log() {
        let log = "\
LaTeX Warning: Reference `a' on page 1 undefined on input line 4.
./parts/one.tex:12: Undefined control sequence.
l.12 Some text \\wrong
                      more text
C:/work/b.tex:3: LaTeX Error: Missing \\begin{document}.
! Emergency stop.
./a.tex:9: Emergency stop.
./a.tex:9:  ==> Fatal error occurred, no output PDF file produced!
(/usr/share/x.sty Package: x 2020: something)
";
        let problems = parse_log(log);
        let summary: Vec<_> = problems
            .iter()
            .map(|problem| {
                let place = problem.place.as_ref();
                (
                    place.map(|it| (it.file.to_str().unwrap(), it.line)),
                    problem.message.as_str(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (Some(("parts/one.tex", 12)), "Undefined command \\wrong"),
                (
                    Some(("C:/work/b.tex", 3)),
                    "LaTeX Error: Missing \\begin{document}."
                ),
                (None, "Reference `a' on page 1 undefined on input line 4."),
            ]
        );
    }

    #[test]
    fn missing_fonts_are_recognised() {
        let log = "./a.tex:3: Package fontspec Error: \n\
            (fontspec)                The font \"Roboto Slab\" cannot be found; this may\n\
            (fontspec)                be but usually is not a fontspec bug.\nFor immediate help";
        let problems = parse_log(log);
        assert_eq!(problems.len(), 1);
        assert_eq!(
            problems[0].message,
            "The font \"Roboto Slab\" cannot be found"
        );
        assert_eq!(problems[0].place.as_ref().unwrap().line, 3);
        let font = crate::missing_font;
        assert_eq!(font(&problems[0].message), Some("Roboto Slab"));
        assert_eq!(
            font("unknown font family: roboto slab"),
            Some("roboto slab")
        );
        assert_eq!(font("The font \"My.otf\" cannot be found"), None);
    }
}
