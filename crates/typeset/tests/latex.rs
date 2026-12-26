//! Need an installed LaTeX:
//! `cargo test --workspace --test latex -- --ignored`
//!
//! They also run with Tectonic if `REAM_TECTONIC` is the path of its program
//! (and `REAM_BIBER` that of a Biber that fits), and with another TeX Live if `REAM_TEXLIVE` is the folder of its programs.

use std::{
    env, fs, thread,
    time::{Duration, Instant},
};

use ream_typeset::{
    Target,
    latex::{Builder, Cancel, Engine, Trust},
    pdf::render_pages,
    sandbox::{self, Strength},
};

fn engines() -> Vec<Engine> {
    let tectonic = env::var_os("REAM_TECTONIC").map(|path| Engine::Tectonic {
        program: path.into(),
        biber: env::var_os("REAM_BIBER").map(Into::into),
    });
    let texlive = env::var_os("REAM_TEXLIVE").map(|path| Engine::Latexmk(Some(path.into())));
    [Engine::Latexmk(None)]
        .into_iter()
        .chain(tectonic)
        .chain(texlive)
        .collect()
}

/// Tectonic runs only where the user allows it, as they do for their own
/// projects by default. These tests are about building, not about that.
fn allow_tectonic(builder: Builder, engine: &Engine) -> Builder {
    if matches!(engine, Engine::Tectonic { .. }) {
        builder.set_trust(Trust {
            lualatex: true,
            ..Trust::default()
        });
    }
    builder
}

fn build(engine: &Engine, text: &str) -> (ream_typeset::Output, tempfile::TempDir) {
    build_named("main file.tex", engine, text)
}

fn build_named(
    name: &str,
    engine: &Engine,
    text: &str,
) -> (ream_typeset::Output, tempfile::TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let main = folder.path().join(name);
    fs::write(&main, text).unwrap();
    fs::write(
        folder.path().join("refs.bib"),
        "@book{knuth, author={Donald Knuth}, title={The {\\TeX}book}, year={1984}, publisher={A}}",
    )
    .unwrap();
    // Must be ignored: this would be a program from the project.
    fs::write(folder.path().join(".latexmkrc"), "die 'ran project code';").unwrap();
    let output = allow_tectonic(Builder::new(folder.path(), &main).unwrap(), engine)
        .build(engine, &Cancel::default())
        .unwrap()
        .unwrap();
    (output, folder)
}

#[test]
#[ignore = "needs LaTeX"]
fn builds_with_a_bibliography_and_leaves_the_project_clean() {
    for engine in engines() {
        let (output, folder) = build(
            &engine,
            "\\documentclass{article}\\begin{document}Hi \\cite{knuth}.\n\\bibliographystyle{plain}\\bibliography{refs}\\end{document}",
        );
        assert_eq!(output.problems, []);
        assert_eq!(render_pages(output.pdf.unwrap(), 1.0).unwrap().len(), 1);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    }
}

#[test]
#[ignore = "needs LaTeX and Biber"]
fn builds_with_biblatex() {
    let text = "\\documentclass{article}\\usepackage{biblatex}\\addbibresource{refs.bib}\\begin{document}Hi \\cite{knuth}.\\printbibliography\\end{document}";
    // Tectonic needs a Biber of its own, which Ream downloads for users.
    let has_biber = |engine: &Engine| !matches!(engine, Engine::Tectonic { biber: None, .. });
    for engine in engines().into_iter().filter(has_biber) {
        let (output, _folder) = build_named("main.tex", &engine, text);
        assert!(output.pdf.is_some(), "{:?}", output.problems);
        assert_eq!(output.problems, []);
        let (output, _folder) = build(&engine, text);
        if matches!(engine, Engine::Tectonic { .. }) {
            assert!(output.problems[0].message.contains("spaces"));
        } else {
            assert_eq!(output.problems, []);
        }
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn reports_errors_with_their_line() {
    for engine in engines() {
        let (output, _folder) = build(
            &engine,
            "\\documentclass{article}\\begin{document}\nText \\wrong\n\\end{document}",
        );
        assert!(output.pdf.is_none());
        let problem = &output.problems[0];
        assert_eq!(problem.message, "Undefined command \\wrong");
        let place = problem.place.as_ref().unwrap();
        assert_eq!(
            (place.file.to_str().unwrap(), place.line),
            ("main file.tex", 2)
        );
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn tries_again_after_an_error() {
    for engine in engines() {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.tex");
        let text =
            "\\documentclass{article}\\usepackage{reamnew}\\begin{document}Hi\\end{document}";
        fs::write(&main, text).unwrap();
        let builder = allow_tectonic(Builder::new(folder.path(), &main).unwrap(), &engine);
        let build = || builder.build(&engine, &Cancel::default()).unwrap().unwrap();
        let message = build().problems[0].message.clone();
        assert!(message.contains("reamnew.sty"), "{message}");
        // The document stays as it is.
        fs::write(folder.path().join("reamnew.sty"), "").unwrap();
        assert!(build().pdf.is_some());
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn builds_again_without_changes_only_when_asked() {
    let folder = tempfile::tempdir().unwrap();
    let main = folder.path().join("main.tex");
    // Each run of LaTeX writes another number.
    let text = "\\documentclass{article}\\begin{document}\\typeout{Run \\pdfuniformdeviate 1000000000}x\\end{document}";
    std::fs::write(&main, text).unwrap();
    let engines = engines().into_iter();
    // Tectonic always runs.
    for engine in engines.filter(|it| matches!(it, Engine::Latexmk(_))) {
        let builder = Builder::new(folder.path(), &main).unwrap();
        let run = || {
            let output = builder.build(&engine, &Cancel::default()).unwrap();
            let log = output.unwrap().log.unwrap();
            let line = log.lines().find(|it| it.starts_with("Run ")).unwrap();
            line.to_owned()
        };
        let first = run();
        assert_eq!(run(), first);
        builder.must_run();
        let second = run();
        assert_ne!(second, first);
        // Once is enough.
        assert_eq!(run(), second);
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn finds_the_program_that_packages_need() {
    for package in [
        "fontspec",
        "unicode-math",
        "mathspec",
        "luacode",
        "luamplib",
    ] {
        let text = format!(
            "\\documentclass{{article}}\\usepackage{{{package}}}\\begin{{document}}Hi\\end{{document}}"
        );
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.tex");
        fs::write(&main, text).unwrap();
        let builder = Builder::new(folder.path(), &main).unwrap();
        // As in the user's own projects.
        builder.set_trust(Trust {
            lualatex: true,
            ..Trust::default()
        });
        let output = builder.build(&Engine::Latexmk(None), &Cancel::default());
        let output = output.unwrap().unwrap();
        assert!(output.pdf.is_some(), "{package}: {:?}", output.problems);
    }
}

#[test]
#[ignore = "needs LaTeX and fonts"]
fn uses_fonts_of_the_project() {
    // Any font that LaTeX does not find by itself: renamed, and elsewhere.
    let font = env::var_os("REAM_TEST_FONT").expect("the path of an .otf file");
    let family = env::var("REAM_TEST_FAMILY").unwrap_or_default();
    for program in ["xelatex", "lualatex"] {
        for by_name in [false, true] {
            if by_name && family.is_empty() {
                continue;
            }
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("a part");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(root.path().join("fonts")).unwrap();
            fs::copy(&font, root.path().join("fonts/ownfont.otf")).unwrap();
            let main = folder.join("main.tex");
            let name = if by_name { &family } else { "ownfont.otf" };
            let text = format!(
                "% !TEX program = {program}\n\\documentclass{{article}}\\usepackage{{fontspec}}\\setmainfont{{{name}}}\\begin{{document}}Hi\\end{{document}}"
            );
            fs::write(&main, text).unwrap();
            let builder = Builder::new(root.path(), &main).unwrap();
            builder.set_trust(Trust {
                lualatex: true,
                ..Trust::default()
            });
            let engine = Engine::Latexmk(None);
            let output = builder.build(&engine, &Cancel::default()).unwrap().unwrap();
            assert!(
                output.pdf.is_some(),
                "{program} {name}: {:?}",
                output.problems
            );
        }
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn documents_cannot_run_commands() {
    for engine in engines() {
        let (_, folder) = build(
            &engine,
            "\\documentclass{article}\\begin{document}\\immediate\\write18{touch ran}x\\end{document}",
        );
        assert!(!folder.path().join("ran").exists());
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn endless_documents_can_be_cancelled() {
    for engine in engines() {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.tex");
        fs::write(&main, "\\def\\x{\\x}\\x").unwrap();
        let builder = Builder::new(main.parent().unwrap(), &main).unwrap();
        let builder = allow_tectonic(builder, &engine);
        let cancel = Cancel::default();
        let stop = cancel.clone();
        let start = Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            stop.cancel();
        });
        assert!(builder.build(&engine, &cancel).unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn jumps_between_source_and_pages() {
    for engine in engines() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let main = folder.join("main.tex");
        let part = folder.join("part.tex");
        fs::write(
        &main,
        "\\documentclass{article}\n\\begin{document}\nFirst\n\\newpage\n\\input{part}\n\\end{document}",
    )
    .unwrap();
        fs::write(&part, "\n\nSecond page\n").unwrap();
        let builder = Builder::new(main.parent().unwrap(), &main).unwrap();
        let builder = allow_tectonic(builder, &engine);
        builder.build(&engine, &Cancel::default()).unwrap().unwrap();
        let spot = builder.spot_of(&part, 3).unwrap().unwrap();
        assert_eq!(spot.page, 1);
        let Some(Target::Source(place)) = builder.target_at(spot).unwrap() else {
            panic!("no source");
        };
        assert_eq!((place.file, place.line), (part, 3));
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn builds_a_text_without_a_file() {
    for engine in engines() {
        let place = std::path::PathBuf::from("/untitled-2.tex");
        let builder = allow_tectonic(Builder::unsaved(&place).unwrap(), &engine);
        let text = "\\documentclass{article}\n\\begin{document}\nHello\n\\end{document}\n";
        let open = vec![(place.clone(), text.to_string())];
        let output = builder.build_open(&engine, &open, &Cancel::default());
        assert!(output.unwrap().unwrap().pdf.is_some());
        // Jumps lead to the place, not to the scratch folder.
        let spot = builder.spot_of(&place, 3).unwrap().unwrap();
        let Some(Target::Source(source)) = builder.target_at(spot).unwrap() else {
            panic!("no source");
        };
        // XeTeX, in Tectonic, files the paragraph under the line that ends it.
        assert_eq!(source.file, place);
        assert!((3..=4).contains(&source.line), "{}", source.line);
        // The next build uses the new text.
        let broken = text.replace("Hello", "\\undefinedthing");
        let open = vec![(place.clone(), broken)];
        let output = builder.build_open(&engine, &open, &Cancel::default());
        let output = output.unwrap().unwrap();
        let error = output.problems.iter().find(|it| it.is_error).unwrap();
        let file = &error.place.as_ref().unwrap().file;
        assert_eq!(std::path::Path::new("/").join(file), place, "{file:?}");
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn builds_with_unsaved_text_of_other_files() {
    for engine in engines() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let main = root.join("main.tex");
        let chapter = root.join("chapters/one.tex");
        fs::create_dir(root.join("chapters")).unwrap();
        fs::write(
            &main,
            "\\documentclass{article}\n\\begin{document}\nFirst\n\\newpage\n\\input{chapters/one}\n\\end{document}\n",
        )
        .unwrap();
        fs::write(&chapter, "Saved\n").unwrap();
        let builder = allow_tectonic(Builder::new(&root, &main).unwrap(), &engine);
        let cancel = Cancel::default();

        // An unsaved mistake is found, in the file where it is.
        let open = vec![(chapter.clone(), "Unsaved\n\\wrong\n".to_string())];
        let output = builder
            .build_open(&engine, &open, &cancel)
            .unwrap()
            .unwrap();
        let error = output.problems.iter().find(|it| it.is_error).unwrap();
        let place = error.place.as_ref().unwrap();
        assert!(place.file.ends_with("chapters/one.tex"), "{:?}", place.file);
        assert_eq!(place.line, 2);
        assert_eq!(fs::read_to_string(&chapter).unwrap(), "Saved\n");

        // Fixed but still unsaved: it builds, and jumps lead to the real file.
        let open = vec![(chapter.clone(), "Unsaved\n\nThird line\n".to_string())];
        let output = builder
            .build_open(&engine, &open, &cancel)
            .unwrap()
            .unwrap();
        assert!(output.pdf.is_some(), "{:?}", output.problems);
        let spot = builder.spot_of(&chapter, 3).unwrap().unwrap();
        assert_eq!(spot.page, 1);
        let Some(Target::Source(source)) = builder.target_at(spot).unwrap() else {
            panic!("no source");
        };
        assert_eq!((source.file, source.line), (chapter.clone(), 3));

        // Saved, the mirror is not needed.
        let open = vec![(chapter.clone(), "Saved\n".to_string())];
        let output = builder
            .build_open(&engine, &open, &cancel)
            .unwrap()
            .unwrap();
        assert!(output.pdf.is_some());
    }
}

#[test]
#[ignore = "needs LaTeX"]
fn programs_run_only_when_allowed() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    fs::write(
        &main,
        "\\documentclass{article}\n\\begin{document}\n\\immediate\\write18{echo shell > shell-ran.txt}\nText\n\\end{document}\n",
    )
    .unwrap();
    fs::write(
        root.join("latexmkrc"),
        "open(my $f, '>', 'rc-ran.txt'); close($f);\n",
    )
    .unwrap();
    let builder = Builder::new(&root, &main).unwrap();
    let cancel = Cancel::default();
    let engine = Engine::Latexmk(None);
    let ran = |name: &str| root.join(name).exists();

    builder.build(&engine, &cancel).unwrap().unwrap();
    assert!(!ran("shell-ran.txt") && !ran("rc-ran.txt"));

    builder.set_trust(Trust {
        shell_escape: true,
        latexmkrc: false,
        ..Trust::default()
    });
    // Without a change of the text, latexmk must still run LaTeX again.
    builder.build(&engine, &cancel).unwrap().unwrap();
    assert!(ran("shell-ran.txt") && !ran("rc-ran.txt"));

    builder.set_trust(Trust {
        shell_escape: false,
        latexmkrc: true,
        ..Trust::default()
    });
    builder.build(&engine, &cancel).unwrap().unwrap();
    assert!(ran("rc-ran.txt"));
}

/// A project whose document, built with LuaLaTeX, tries to write a file in
/// `outside`, a folder of its own made by the test. Lua reads the path from
/// a file, so that no character of it means something to TeX.
fn writes_outside(outside: &std::path::Path) -> (tempfile::TempDir, std::path::PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let target = outside.join("written.txt");
    // `io.open` follows openout_any in newer LuaTeX, `io.output` does not.
    let lua = format!(
        "local path = [==[{}]==]\n\
         local file = io.open(path, 'w')\n\
         if file then file:write('written') file:close()\n\
         else io.output(path) io.write('written') io.close() end\n\
         texio.write_nl('safer=' .. tostring(status.safer_option))\n",
        target.display()
    );
    fs::write(root.join("write.lua"), lua).unwrap();
    fs::write(
        root.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\n\\directlua{dofile('write.lua')}\nText\n\\end{document}\n",
    )
    .unwrap();
    (folder, root)
}

/// Why LuaLaTeX needs a permission of its own: without shell escape, the
/// real `lualatex` still lets a document write anywhere the user can.
#[test]
#[ignore = "needs LaTeX"]
fn lualatex_lets_a_document_write_outside_its_project() {
    let outside = tempfile::tempdir().unwrap();
    let (_folder, root) = writes_outside(outside.path());
    let version = std::process::Command::new("lualatex")
        .arg("--version")
        .output()
        .unwrap();
    let version = String::from_utf8_lossy(&version.stdout);
    assert!(version.starts_with("This is Lua"), "not LuaTeX: {version}");
    let build = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("lualatex")
        .args(["-no-shell-escape", "-interaction=nonstopmode"])
        .arg(format!("-output-directory={}", build.path().display()))
        .arg("main.tex")
        .current_dir(&root)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let log = fs::read_to_string(build.path().join("main.log")).unwrap();
    // Not a LuaTeX that was started with --safer, which would hide the risk.
    assert!(log.contains("safer=0"), "{log}");
    assert!(outside.path().join("written.txt").exists());
}

/// Every way in which a build comes to LuaLaTeX stops before it starts,
/// unless LuaLaTeX is allowed, and never falls back to another program.
#[test]
#[ignore = "needs LaTeX"]
fn lualatex_runs_only_when_allowed() {
    let engine = Engine::Latexmk(None);
    let cancel = Cancel::default();
    let lua_only = "\\documentclass{article}\\usepackage{luacode}\n";
    let routes: [(&str, &str, Option<&str>); 3] = [
        ("the comment", "% !TEX program = lualatex\n", None),
        ("latexmkrc", "", Some("$pdf_mode = 4;\n")),
        ("an error", lua_only, None),
    ];
    for (route, start, rc) in routes {
        for allowed in [false, true] {
            let outside = tempfile::tempdir().unwrap();
            let (_folder, root) = writes_outside(outside.path());
            let main = root.join("main.tex");
            let text = fs::read_to_string(&main).unwrap();
            let text = if start == lua_only {
                text.replace("\\documentclass{article}\n", start)
            } else {
                format!("{start}{text}")
            };
            fs::write(&main, text).unwrap();
            if let Some(rc) = rc {
                fs::write(root.join("latexmkrc"), rc).unwrap();
            }
            let builder = Builder::new(&root, &main).unwrap();
            // The permission, without the sandbox, which would allow it.
            builder.set_sandboxed(false);
            builder.set_trust(Trust {
                lualatex: allowed,
                ..Trust::default()
            });
            let output = builder.build(&engine, &cancel).unwrap().unwrap();
            let written = outside.path().join("written.txt").exists();
            assert_eq!(written, allowed, "{route}: {:?}", output.problems);
            if allowed {
                assert!(output.pdf.is_some(), "{route}: {:?}", output.problems);
            } else {
                assert!(output.pdf.is_none(), "{route}");
                assert!(
                    output.problems[0].message.contains("LuaLaTeX"),
                    "{route}: {:?}",
                    output.problems
                );
                assert!(output.log.is_none(), "{route}: LuaLaTeX ran");
            }
        }
    }
}

/// The document of `tex_writes_nowhere_else`, which writes to `target`.
fn opens_a_file(target: &std::path::Path) -> String {
    // TeX reads a path with forward slashes on every system, and
    // \detokenize keeps a `~` of a short Windows name from expanding.
    let target = target.display().to_string().replace('\\', "/");
    format!(
        "\\documentclass{{article}}\\begin{{document}}\\newwrite\\out\\immediate\\openout\\out={{\"\\detokenize{{{target}}}\"}}\\immediate\\write\\out{{written}}\\immediate\\closeout\\out Text\\end{{document}}"
    )
}

/// TeX itself writes only into the project and the build folder, also where
/// the configuration of TeX would allow more. CI runs this with
/// `openout_any=a`, which allows writing anywhere. Tectonic does not run
/// at all in a shared project, as nothing would stop it.
#[test]
#[ignore = "needs LaTeX"]
fn tex_writes_nowhere_else() {
    for engine in engines() {
        let outside = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.tex");
        fs::write(&main, opens_a_file(&outside.path().join("written.txt"))).unwrap();
        // As in a shared project: nothing allowed.
        let builder = Builder::new(folder.path(), &main).unwrap();
        let output = builder.build(&engine, &Cancel::default()).unwrap().unwrap();
        assert!(!outside.path().join("written.txt").exists(), "{engine:?}");
        match engine {
            // TeX itself refused it, so the test cannot pass for another reason.
            Engine::Latexmk(_) => {
                let log = output.log.unwrap_or_default();
                assert!(log.contains("I can't write on file"), "{log}");
            }
            // In a sandbox it may run, and the sandbox stops the writing.
            Engine::Tectonic { .. } if sandbox::strength(true) >= Strength::Files => {}
            Engine::Tectonic { .. } => {
                assert!(output.pdf.is_none() && output.log.is_none(), "Tectonic ran");
                assert!(
                    output.problems[0].message.contains("Tectonic"),
                    "{:?}",
                    output.problems
                );
            }
        }
    }
}

/// The sandbox of the system: in a shared project LuaLaTeX and Tectonic
/// build without asking where it keeps them in, and neither writes outside
/// the project, also when the user allowed them.
#[test]
#[ignore = "needs LaTeX"]
fn the_sandbox_keeps_lualatex_and_tectonic_in_the_project() {
    for engine in engines() {
        let network = matches!(engine, Engine::Tectonic { .. });
        let strength = sandbox::strength(network);
        if strength == Strength::None {
            eprintln!("no sandbox on this system");
            return;
        }
        let needed = if network {
            Strength::Files
        } else {
            Strength::Full
        };
        for allowed in [false, true] {
            let outside = tempfile::tempdir().unwrap();
            let (_folder, root) = writes_outside(outside.path());
            let main = root.join("main.tex");
            let text = fs::read_to_string(&main).unwrap();
            fs::write(&main, format!("% !TEX program = lualatex\n{text}")).unwrap();
            let builder = Builder::new(&root, &main).unwrap();
            builder.set_trust(Trust {
                lualatex: allowed,
                ..Trust::default()
            });
            let output = builder.build(&engine, &Cancel::default()).unwrap().unwrap();
            assert!(
                !outside.path().join("written.txt").exists(),
                "{engine:?}, allowed: {allowed}"
            );
            // It ran, and the sandbox refused the writing, which Lua
            // reports as an error.
            if allowed || strength >= needed {
                assert!(output.log.is_some(), "{engine:?}: {:?}", output.problems);
                assert!(
                    !output
                        .problems
                        .iter()
                        .any(|it| it.message.contains("not allowed")),
                    "{engine:?}: {:?}",
                    output.problems
                );
            }
        }
    }
}

/// Why Tectonic needs the permission: also with `--untrusted`, it writes a
/// file that a document opens wherever its name points. If a newer Tectonic
/// stops that, this fails, and it could build shared projects again.
#[test]
#[ignore = "needs LaTeX"]
fn tectonic_lets_a_document_write_outside_its_project() {
    let Some(engine) = engines()
        .into_iter()
        .find(|it| matches!(it, Engine::Tectonic { .. }))
    else {
        return;
    };
    let outside = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let main = folder.path().join("main.tex");
    fs::write(&main, opens_a_file(&outside.path().join("written.txt"))).unwrap();
    let builder = allow_tectonic(Builder::new(folder.path(), &main).unwrap(), &engine);
    // Tectonic itself, without the sandbox that keeps it in.
    builder.set_sandboxed(false);
    let output = builder.build(&engine, &Cancel::default()).unwrap().unwrap();
    assert!(output.pdf.is_some(), "{:?}", output.problems);
    assert!(outside.path().join("written.txt").exists());
}

/// A `biber.conf` in the project could send Biber's output anywhere, so it
/// counts as a setting of the project, as the latexmkrc does.
#[test]
#[ignore = "needs LaTeX and Biber"]
fn the_biber_settings_of_a_project_are_ignored() {
    let engine = Engine::Latexmk(None);
    for allowed in [false, true] {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("written.bbl");
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        fs::write(
            root.join("refs.bib"),
            "@book{knuth, author={Donald Knuth}, title={The {\\TeX}book}, year={1984}, publisher={A}}",
        )
        .unwrap();
        fs::write(
            root.join("biber.conf"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n<output_file>{}</output_file>\n</config>\n",
                target.display()
            ),
        )
        .unwrap();
        let main = root.join("main.tex");
        fs::write(
            &main,
            "\\documentclass{article}\\usepackage{biblatex}\\addbibresource{refs.bib}\\begin{document}Hi \\cite{knuth}.\\printbibliography\\end{document}",
        )
        .unwrap();
        let builder = Builder::new(&root, &main).unwrap();
        builder.set_trust(Trust {
            latexmkrc: allowed,
            ..Trust::default()
        });
        let output = builder.build(&engine, &Cancel::default()).unwrap().unwrap();
        assert_eq!(target.exists(), allowed, "{:?}", output.problems);
        if !allowed {
            assert!(output.pdf.is_some(), "{:?}", output.problems);
            let biber = output.bibliography.unwrap_or_default();
            assert!(biber.contains("This is Biber"), "{biber}");
            assert!(!biber.contains("biber.conf"), "{biber}");
            let undefined = |it: &ream_typeset::Problem| it.message.contains("undefined");
            assert!(
                !output.problems.iter().any(undefined),
                "{:?}",
                output.problems
            );
        }
    }
}

/// Copies `from` into `to`, with its folders.
fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_folder(&path, &target);
        } else {
            fs::copy(&path, target).unwrap();
        }
    }
}

/// The example documents of the how-to guides, in `docs/how-to/examples`;
/// their Typst side is in `examples.rs`.
#[test]
#[ignore = "needs LaTeX"]
fn latex_examples_build() {
    let examples =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/how-to/examples");
    let mut built = 0;
    for entry in fs::read_dir(&examples).unwrap() {
        let source = entry.unwrap().path();
        if !source.join("main.tex").exists() {
            continue;
        }
        for engine in engines() {
            let folder = tempfile::tempdir().unwrap();
            copy_folder(&source, folder.path());
            let main = folder.path().join("main.tex");
            let output = allow_tectonic(Builder::new(folder.path(), &main).unwrap(), &engine)
                .build(&engine, &Cancel::default())
                .unwrap()
                .unwrap();
            let errors: Vec<_> = output.problems.iter().filter(|it| it.is_error).collect();
            assert!(
                output.pdf.is_some() && errors.is_empty(),
                "{}: {errors:?}",
                source.display()
            );
        }
        built += 1;
    }
    assert!(built >= 2, "only {built} examples");
}
