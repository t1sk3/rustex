use std::fs;

use gpui_kit::component::WindowExt;
use gpui_kit::{
    AnyWindowHandle, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    TestAppContext, VisualTestContext, base::Root, size, test::TestWindowExt as _,
};

use super::*;
use crate::session::{Session, Stage};
use crate::{document::Backups, key, shared_editor::About};
use ream_collab::comments::State;
use ream_collab::{
    Caret, Event, FileId, Invites, Manage, Message, Person, REFUSED, Remark, Role, SharedProject,
    SharedText,
};
use ream_project::{Recovery, TextEdit};

struct Fixture {
    folder: tempfile::TempDir,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Fixture {
    /// Opens a project with the given files.
    fn new(files: &[(&str, &str)], cx: &mut TestAppContext) -> Self {
        Self::with_settings(Settings::default(), files, cx)
    }

    fn with_settings(settings: Settings, files: &[(&str, &str)], cx: &mut TestAppContext) -> Self {
        cx.update(|cx| crate::init(settings, cx));
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let file = folder.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        let start = Start::Folder(folder.path().to_path_buf());
        let mut workspace = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(start, Vec::new(), window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        Self {
            folder,
            window: window.into(),
            workspace: workspace.unwrap(),
        }
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                self.workspace.update(cx, |this, cx| f(this, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    fn open(&self, name: &str, cx: &mut TestAppContext) {
        let path = self.folder.path().join(name);
        self.update(cx, |this, window, cx| this.open_path(&path, window, cx));
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn finish_build(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }

    fn type_text(&self, text: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| window.input(text, cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, keys: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| {
            window.press(keys, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn disk(&self, name: &str) -> String {
        fs::read_to_string(self.folder.path().join(name)).unwrap()
    }

    fn tabs(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.workspace.read_with(cx, |this, cx| {
            this.tabs
                .documents
                .iter()
                .map(|it| it.document.read(cx).title().to_string())
                .collect()
        })
    }
}

#[gpui_kit::test]
fn typing_then_saving_writes_the_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("note.txt", "text")], cx);
    fixture.open("note.txt", cx);
    fixture.type_text("new ", cx);
    assert_eq!(fixture.disk("note.txt"), "text");
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("note.txt"), "new text");
}

#[gpui_kit::test]
fn opening_a_file_twice_reuses_its_tab(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", ""), ("b.txt", "")], cx);
    for name in ["a.txt", "b.txt", "a.txt"] {
        fixture.open(name, cx);
    }
    assert_eq!(fixture.tabs(cx), ["a.txt", "b.txt"]);
    fixture
        .workspace
        .read_with(cx, |this, _| assert_eq!(this.tabs.active, 0));
}

#[gpui_kit::test]
fn closing_a_changed_tab_asks_first(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a"), ("b.txt", "b")], cx);
    fixture.open("a.txt", cx);
    fixture.open("b.txt", cx);
    fixture.type_text("x", cx);

    fixture.press(key!("w"), cx);
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fixture.tabs(cx), ["a.txt", "b.txt"]);

    fixture.press(key!("w"), cx);
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert_eq!(fixture.tabs(cx), ["a.txt"]);
    assert_eq!(fixture.disk("b.txt"), "xb");

    fixture.press(key!("w"), cx);
    assert!(!cx.has_pending_prompt());
    assert!(fixture.tabs(cx).is_empty());
}

#[gpui_kit::test]
fn closing_the_window_asks_about_changes(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a")], cx);
    fixture.open("a.txt", cx);
    fixture.type_text("x", cx);
    let mut visual = VisualTestContext::from_window(fixture.window, cx);
    assert!(!visual.simulate_close());
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(fixture.disk("a.txt"), "a");
}

#[gpui_kit::test]
fn changes_by_other_programs_are_not_lost(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one\ntwo")], cx);
    fixture.open("a.txt", cx);
    let path = fixture.folder.path().join("a.txt");

    // Without own changes, the new version is shown.
    fs::write(&path, "one\ntwo\nthree").unwrap();
    fixture.update(cx, |this, window, cx| {
        this.look_for_outside_changes(window, cx)
    });
    fixture.workspace.read_with(cx, |this, cx| {
        let document = this.tabs.documents[0].document.read(cx);
        assert_eq!(document.text(cx), "one\ntwo\nthree");
        assert!(!document.is_dirty());
    });

    // With own changes, saving asks first.
    fixture.type_text("mine ", cx);
    fs::write(&path, "theirs").unwrap();
    fixture.update(cx, |this, window, cx| {
        this.look_for_outside_changes(window, cx)
    });
    fixture.press(key!("s"), cx);
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fixture.disk("a.txt"), "theirs");
    fixture.press(key!("s"), cx);
    cx.simulate_prompt_answer("Overwrite");
    cx.run_until_parked();
    assert_eq!(fixture.disk("a.txt"), "mine one\ntwo\nthree");
}

#[gpui_kit::test]
fn appearance_is_toggled_and_remembered(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "")], cx);
    fixture.open("a.txt", cx);
    let dark = |cx: &mut TestAppContext| cx.update(|cx| cx.theme().is_dark());
    let before = dark(cx);
    fixture.press(key!("shift-d"), cx);
    assert_eq!(dark(cx), !before);
    fixture.press(key!("shift-d"), cx);
    assert_eq!(dark(cx), before);
    cx.update(|cx| assert_ne!(cx.global::<Settings>().appearance, Appearance::System));
}

#[gpui_kit::test]
fn parts_are_built_through_their_main_file(cx: &mut TestAppContext) {
    let files = [
        ("main.typ", "#include \"part.typ\""),
        ("part.typ", "text"),
        ("thesis.tex", ""),
        ("chapter.tex", "% !TEX root = thesis.tex\n"),
        ("notes.txt", ""),
    ];
    let fixture = Fixture::new(&files, cx);
    let folder = fixture.folder.path().canonicalize().unwrap();
    let main_of = |name: &str, cx: &mut TestAppContext| {
        let (file, text) = TextFile::open(&folder.join(name)).unwrap();
        fixture.update(cx, |this, window, cx| {
            let document = cx.new(|cx| Document::open(file, text, window, cx));
            this.main_file_of(document.read(cx), cx)
        })
    };
    // Found by what includes it, in both languages.
    assert_eq!(main_of("part.typ", cx), Some(folder.join("main.typ")));
    assert_eq!(main_of("main.typ", cx), Some(folder.join("main.typ")));
    assert_eq!(main_of("chapter.tex", cx), Some(folder.join("thesis.tex")));
    assert_eq!(main_of("notes.txt", cx), None);
    fixture.update(cx, |this, window, cx| {
        this.choose_main_file(Some(folder.join("main.typ")), window, cx);
    });
    assert_eq!(main_of("part.typ", cx), Some(folder.join("main.typ")));
    assert_eq!(main_of("chapter.tex", cx), Some(folder.join("thesis.tex")));
}

#[gpui_kit::test]
fn autosave_waits_for_a_pause_and_never_overwrites_others(cx: &mut TestAppContext) {
    let mut settings = Settings::default();
    settings.autosave = true;
    let fixture = Fixture::with_settings(settings, &[("a.txt", "a")], cx);
    fixture.open("a.txt", cx);
    fixture.type_text("x", cx);
    assert_eq!(fixture.disk("a.txt"), "a");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(fixture.disk("a.txt"), "xa");

    fs::write(fixture.folder.path().join("a.txt"), "theirs").unwrap();
    fixture.type_text("y", cx);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(fixture.disk("a.txt"), "theirs");
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
fn unsaved_text_survives_a_crash_until_saved(cx: &mut TestAppContext) {
    let backups = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(&[("a.txt", "a")], cx);
    let (recovery, _) = Recovery::start(backups.path()).unwrap();
    cx.update(|cx| cx.set_global(Backups(Some(recovery))));
    fixture.open("a.txt", cx);
    fixture.type_text("x", cx);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();

    // "Crash", then start again in the same process.
    cx.update(|cx| cx.set_global(Backups(None)));
    let (recovery, mut unsaved) = Recovery::start(backups.path()).unwrap();
    cx.update(|cx| cx.set_global(Backups(Some(recovery))));
    assert_eq!(unsaved.len(), 1);
    let (id, unsaved) = unsaved.remove(0);
    let restored = fixture.update(cx, |_, window, cx| {
        cx.new(|cx| Document::restore(id, unsaved, window, cx))
    });
    restored.read_with(cx, |document, cx| {
        assert_eq!(document.text(cx), "xa");
        assert!(document.is_dirty());
    });
    restored.update(cx, |document, cx| {
        assert!(!document.conflicts_with_disk(cx));
        document.save(cx).unwrap();
    });
    assert_eq!(fixture.disk("a.txt"), "xa");

    cx.update(|cx| cx.set_global(Backups(None)));
    let (_recovery, unsaved) = Recovery::start(backups.path()).unwrap();
    assert!(unsaved.is_empty());
}

#[gpui_kit::test]
fn discarded_text_does_not_come_back(cx: &mut TestAppContext) {
    let backups = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(&[("a.txt", "a")], cx);
    let (recovery, _) = Recovery::start(backups.path()).unwrap();
    cx.update(|cx| cx.set_global(Backups(Some(recovery))));
    fixture.open("a.txt", cx);
    fixture.type_text("x", cx);
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    fixture.press(key!("w"), cx);
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    cx.update(|cx| cx.set_global(Backups(None)));
    let (_recovery, unsaved) = Recovery::start(backups.path()).unwrap();
    assert!(unsaved.is_empty());
}

#[gpui_kit::test]
fn find_opens_in_the_editor(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "some text")], cx);
    fixture.open("a.txt", cx);
    fixture.press(key!("f"), cx);
    fixture.workspace.read_with(cx, |this, cx| {
        let editor = this.tabs.documents[0].document.read(cx).editor.clone();
        assert!(editor.read(cx).is_searching(cx));
    });
}

#[gpui_kit::test]
fn files_opened_after_a_build_show_their_errors(cx: &mut TestAppContext) {
    let files = [("main.typ", "#include \"part.typ\""), ("part.typ", "#nope")];
    let fixture = Fixture::new(&files, cx);
    let main = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("main.typ");
    fixture.update(cx, |this, window, cx| {
        this.choose_main_file(Some(main), window, cx);
    });
    fixture.open("main.typ", cx);
    fixture.finish_build(cx);
    fixture.open("part.typ", cx);
    fixture.workspace.read_with(cx, |this, cx| {
        let editor = this.tabs.documents[1].document.read(cx).editor.clone();
        assert_eq!(editor.read(cx).marks(cx), 1);
    });
}

#[gpui_kit::test]
fn the_preview_is_exported_as_pdf(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.typ", "Hello")], cx);
    let target = fixture.folder.path().join("out.pdf");
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    fixture.press(key!("e"), cx);
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    cx.run_until_parked();
    assert!(fs::read(&target).unwrap().starts_with(b"%PDF"));
}

#[gpui_kit::test]
fn jumping_to_a_place_opens_its_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a"), ("b.txt", "one\ntwo\nthree")], cx);
    fixture.open("a.txt", cx);
    let path = fixture.folder.path().canonicalize().unwrap().join("b.txt");
    for (range, caret) in [(None, (4, 2)), (Some(9..9), (9, 3))] {
        let place = Place {
            file: path.clone(),
            line: 2,
            range,
        };
        fixture.update(cx, |this, window, cx| {
            this.open_place(&path, &place, window, cx);
            let editor = this.tabs.documents[1].document.read(cx).editor.clone();
            assert_eq!(editor.read(cx).caret(cx), caret);
        });
    }
}

#[gpui_kit::test]
fn renaming_keeps_open_documents_and_the_main_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("main.typ", "a")], cx);
    let folder = fixture.folder.path().canonicalize().unwrap();
    fixture.open("main.typ", cx);
    fixture.type_text("x", cx);
    fixture.update(cx, |this, window, cx| {
        this.choose_main_file(Some(folder.join("main.typ")), window, cx);
        let naming = Naming::Rename(folder.join("main.typ"));
        assert!(this.apply_name(&naming, "../up.typ", window, cx).is_err());
        this.apply_name(&naming, "book.typ", window, cx).unwrap();
        assert_eq!(this.chosen_main_file(cx), Some(&folder.join("book.typ")));
        assert!(this.active_preview(cx).is_some());
    });
    assert_eq!(fixture.tabs(cx), ["book.typ"]);
    fixture.press(key!("s"), cx);
    assert!(!cx.has_pending_prompt());
    assert_eq!(fixture.disk("book.typ"), "xa");
    assert!(!folder.join("main.typ").exists());
}

#[gpui_kit::test]
fn files_dragged_to_a_folder_move_there(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("main.typ", "a")], cx);
    let folder = fixture.folder.path().canonicalize().unwrap();
    fs::create_dir(folder.join("parts")).unwrap();
    fs::write(folder.join("parts/other.typ"), "b").unwrap();
    fixture.open("main.typ", cx);
    fixture.type_text("x", cx);
    fixture.update(cx, |this, window, cx| {
        this.move_into_folder(&folder.join("main.typ"), &folder.join("parts"), window, cx);
        assert!(this.status.contains("Moved main.typ"), "{}", this.status);
        // A folder does not go into itself, and nothing is overwritten.
        this.move_into_folder(&folder.join("parts"), &folder.join("parts"), window, cx);
        fs::write(folder.join("other.typ"), "c").unwrap();
        this.move_into_folder(&folder.join("other.typ"), &folder.join("parts"), window, cx);
        assert!(
            this.status.contains("Cannot move other.typ"),
            "{}",
            this.status
        );
    });
    assert_eq!(fixture.tabs(cx), ["main.typ"]);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("parts/main.typ"), "xa");
    assert_eq!(fixture.disk("parts/other.typ"), "b");
    assert!(!folder.join("main.typ").exists());
    // And back to the top.
    fixture.update(cx, |this, window, cx| {
        this.move_into_folder(&folder.join("parts/main.typ"), &folder, window, cx);
    });
    assert_eq!(fixture.disk("main.typ"), "xa");
}

#[gpui_kit::test]
fn deleting_keeps_documents_with_changes(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a"), ("b.txt", "b")], cx);
    let folder = fixture.folder.path().canonicalize().unwrap();
    fixture.open("a.txt", cx);
    fixture.open("b.txt", cx);
    fixture.type_text("x", cx);
    fixture.update(cx, |this, window, cx| {
        for name in ["a.txt", "b.txt"] {
            fs::remove_file(folder.join(name)).unwrap();
            this.forget_deleted(&folder.join(name), window, cx);
        }
    });
    assert_eq!(fixture.tabs(cx), ["b.txt"]);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("b.txt"), "xb");
}

/// In a session everything is saved a second after typing. That must not
/// bring back what someone deleted in that second.
#[gpui_kit::test]
fn saving_by_itself_does_not_bring_back_deleted_files(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a"), ("b.txt", "b")], cx);
    let folder = fixture.folder.path().canonicalize().unwrap();
    fixture.open("b.txt", cx);
    let session = share(&fixture, cx);
    fixture.type_text("x", cx);
    let id = session.read_with(cx, |it, _| it.project().id_of(&folder.join("b.txt")));
    deliver(&fixture, &session, Message::Removed { id: id.unwrap() }, cx);
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    fixture.update(cx, |this, _, cx| this.scan_folder(cx));
    assert!(!folder.join("b.txt").exists());
    let id = session.read_with(cx, |it, _| it.project().id_of(&folder.join("b.txt")));
    assert_eq!(id, None);
    // The text is still there, and saving it is up to the user.
    assert_eq!(fixture.tabs(cx), ["b.txt"]);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("b.txt"), "xb");
}

#[gpui_kit::test]
fn preview_follows_its_pane(cx: &mut TestAppContext) {
    let text = "#for i in range(30) [Page #i #pagebreak(weak: true)]";
    let this = Fixture::new(&[("main.typ", text)], cx);
    this.open("main.typ", cx);
    this.finish_build(cx);
    let resize = |width: f32, cx: &mut TestAppContext| {
        cx.simulate_window_resize(this.window, size(px(width), px(800.)));
        cx.run_until_parked();
        // The new size is only known after it has been drawn once.
        this.update(cx, |_, _, cx| cx.notify());
    };
    let preview = |cx: &mut TestAppContext| this.update(cx, |it, _, cx| it.active_preview(cx));

    resize(1000., cx);
    let preview = preview(cx).unwrap();
    let (small, _, drawn) = preview.read_with(cx, |it, _| it.view());
    // Only the pages close to the visible part are kept in memory.
    assert!(drawn.contains(&0) && drawn.len() < 8, "{drawn:?}");
    resize(2000., cx);
    let (large, _, _) = preview.read_with(cx, |it, _| it.view());
    assert!(large > small * 1.7, "{small} {large}");

    // Jump far down; the same text stays at the top when the size changes.
    preview.update(cx, |it, cx| {
        it.show(
            ream_typeset::Spot {
                page: 20,
                x: 0.,
                y: 400.,
            },
            cx,
        );
    });
    cx.run_until_parked();
    let (_, _, drawn) = preview.read_with(cx, |it, _| it.view());
    assert!(drawn.contains(&20) && !drawn.contains(&0), "{drawn:?}");
    let before = preview.read_with(cx, |it, _| it.top_point());
    resize(1200., cx);
    let after = preview.read_with(cx, |it, _| it.top_point());
    assert_eq!(after.0, before.0);
    assert!((after.1 - before.1).abs() < 2., "{before:?} {after:?}");

    let (fitting, _, _) = preview.read_with(cx, |it, _| it.view());
    cx.simulate_keystrokes(this.window, "secondary-=");
    let (zoomed, _, _) = preview.read_with(cx, |it, _| it.view());
    assert!(zoomed > fitting * 1.1);
    // A zoom that was chosen does not change with the window.
    resize(1800., cx);
    preview.read_with(cx, |it, _| assert_eq!(it.view().0, zoomed));
    cx.simulate_keystrokes(this.window, "secondary-0");
    resize(1200., cx);
    preview.read_with(cx, |it, _| assert_eq!(it.view().0, fitting));
}

#[gpui_kit::test]
fn untitled_files_are_separate(cx: &mut TestAppContext) {
    let this = Fixture::new(&[("a.typ", "a")], cx);
    for text in ["#one", "#two"] {
        cx.simulate_keystrokes(this.window, "secondary-n");
        this.type_text(text, cx);
    }
    this.finish_build(cx);
    this.update(cx, |it, _, cx| {
        let titles: Vec<_> = it
            .tabs
            .documents
            .iter()
            .map(|it| it.document.read(cx).title())
            .collect();
        assert_eq!(titles, ["Untitled", "Untitled 2"]);
        assert_eq!(it.previews.mains().count(), 2);
        let preview = it.active_preview(cx).unwrap();
        let problem = preview.read(cx).problems[0].message.clone();
        assert!(problem.contains("two"), "{problem}");
    });

    // Not onto a file that is open in another tab.
    this.open("a.typ", cx);
    this.update(cx, |it, window, cx| it.activate(1, window, cx));
    let folder = this.folder.path().canonicalize().unwrap();
    let save_as = |name: &str, cx: &mut TestAppContext| {
        cx.simulate_keystrokes(this.window, "secondary-shift-s");
        let target = folder.join(name);
        cx.simulate_new_path_selection(|_| Some(target));
        cx.run_until_parked();
    };
    save_as("a.typ", cx);
    assert_eq!(this.disk("a.typ"), "a");
    save_as("b.typ", cx);
    assert_eq!(
        this.disk("b.typ"),
        format!("{}#two", super::start::typst_document())
    );
    save_as("c.typ", cx);
    this.type_text("3", cx);
    cx.simulate_keystrokes(this.window, "secondary-s");
    cx.run_until_parked();
    assert_eq!(
        this.disk("b.typ"),
        format!("{}#two", super::start::typst_document())
    );
    assert!(this.disk("c.typ").contains('3'));
}

fn deliver(
    fixture: &Fixture,
    session: &Entity<Session>,
    message: Message,
    cx: &mut TestAppContext,
) {
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |session, cx| {
            session.deliver(Event::Message { from: 1, message }, window, cx);
        });
    });
}

/// Types into a copy that someone else has, and returns it for us.
fn typed(text: &mut SharedText, id: FileId, edit: TextEdit) -> Message {
    let before = text.version();
    text.apply_local(&[edit]).unwrap();
    Message::Update {
        id,
        update: text.news_for(&before).unwrap().unwrap(),
    }
}

#[gpui_kit::test]
fn a_host_and_a_guest_edit_together(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one two"), ("b.txt", "bee")], cx);
    fixture.open("a.txt", cx);
    let session = fixture.update(cx, |this, window, cx| {
        let document = this.active_document().unwrap().read(cx);
        let path = document.path().unwrap().to_path_buf();
        let snapshot = document.editor.read(cx).document().snapshot().unwrap();
        let root = this.folder.clone().unwrap();
        let session = cx.new(|_| Session::offline(&root, &[(path, snapshot)]));
        this.use_session(session.clone(), window, cx);
        session
    });
    let id_of = |name: &str, cx: &mut TestAppContext| {
        let file = fixture.folder.path().canonicalize().unwrap().join(name);
        session.read_with(cx, |it, _| it.project().id_of(&file).unwrap())
    };
    let (a_id, b_id) = (id_of("a.txt", cx), id_of("b.txt", cx));
    let copy = |id: FileId, cx: &mut TestAppContext| {
        session.read_with(cx, |it, _| {
            let snapshot = it.project().text(id).unwrap().snapshot().unwrap();
            SharedText::from_snapshot(&snapshot).unwrap()
        })
    };
    let (mut a, mut b) = (copy(a_id, cx), copy(b_id, cx));
    let sent = |cx: &mut TestAppContext| session.update(cx, |it, _| it.sent());
    sent(cx);

    // What we type reaches the guest, with our caret behind it.
    fixture.type_text("zero ", cx);
    let messages = sent(cx);
    let mut caret = None;
    for message in messages {
        match message {
            Message::Update { update, .. } => drop(a.import(&update).unwrap()),
            Message::Caret(Caret { place, .. }) => caret = place,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(a.text(), "zero one two");
    assert_eq!(a.offset_of(&caret.unwrap().head), Some(5));

    // What the guest types reaches the editor, and the disk on its own.
    let edit = typed(&mut a, a_id, TextEdit::new(12..12, " three"));
    deliver(&fixture, &session, edit.clone(), cx);
    fixture.type_text("x", cx);
    fixture.finish_build(cx);
    assert_eq!(fixture.disk("a.txt"), "zero xone two three");
    // It is passed on to other guests.
    assert!(sent(cx).contains(&edit));
    fixture.press(key!("z"), cx);
    fixture.finish_build(cx);
    assert!(fixture.disk("a.txt").ends_with("three"));

    // Files that nobody here has open are written too.
    let edit = typed(&mut b, b_id, TextEdit::new(0..0, "a "));
    deliver(&fixture, &session, edit, cx);
    fixture.finish_build(cx);
    assert_eq!(fixture.disk("b.txt"), "a bee");
    fixture.open("b.txt", cx);
    sent(cx);
    fixture.type_text("not ", cx);
    for message in sent(cx) {
        if let Message::Update { id, update } = message {
            assert_eq!(id, b_id);
            b.import(&update).unwrap();
        }
    }
    assert_eq!(b.text(), "not a bee");

    // So do changes by other programs, and new files.
    fs::write(fixture.folder.path().join("c.txt"), "sea").unwrap();
    fixture.update(cx, |this, window, cx| {
        this.look_for_outside_changes(window, cx)
    });
    let messages = sent(cx);
    assert!(
        messages
            .iter()
            .any(|it| matches!(it, Message::Text { path, .. } if path == "c.txt"))
    );

    // A guest renames the open file. Typing goes on in it.
    let path = "parts/bee.txt".to_string();
    deliver(&fixture, &session, Message::Moved { id: b_id, path }, cx);
    let root = fixture.folder.path().canonicalize().unwrap();
    let active = |cx: &mut TestAppContext| {
        fixture
            .workspace
            .read_with(cx, |this, cx| this.active_path(cx))
    };
    assert_eq!(active(cx), Some(root.join("parts/bee.txt")));
    sent(cx);
    fixture.type_text("really ", cx);
    let typing = sent(cx);
    assert!(
        typing
            .iter()
            .any(|it| matches!(it, Message::Update { id, .. } if *id == b_id))
    );
    fixture.finish_build(cx);
    assert_eq!(fixture.disk("parts/bee.txt"), "not really a bee");
    assert!(!root.join("b.txt").exists());

    // We rename the folder, and then the guest deletes the file.
    fixture.update(cx, |this, window, cx| {
        let naming = Naming::Rename(root.join("parts"));
        this.apply_name(&naming, "chapters", window, cx).unwrap();
    });
    let path = "chapters/bee.txt".to_string();
    assert!(sent(cx).contains(&Message::Moved { id: b_id, path }));
    assert_eq!(active(cx), Some(root.join("chapters/bee.txt")));
    deliver(&fixture, &session, Message::Removed { id: b_id }, cx);
    assert_eq!(active(cx), Some(root.join("a.txt")));
    assert!(!root.join("chapters").exists());

    // Guests cannot end the session or speak for others.
    deliver(&fixture, &session, Message::People(Vec::new()), cx);
    session.read_with(cx, |it, _| assert_eq!(it.stage(), &Stage::Live));

    fixture.update(cx, |this, _, cx| this.end_session(cx));
    fixture.type_text("y", cx);
    assert!(sent(cx).is_empty());
}

#[gpui_kit::test]
fn a_joined_project_is_opened(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("mine.txt", "mine")], cx);
    let theirs = tempfile::tempdir().unwrap();
    fs::write(theirs.path().join("main.txt"), "hello").unwrap();
    let host = SharedProject::share(theirs.path(), &[], None).unwrap();
    let main = host.id_of(&theirs.path().join("main.txt")).unwrap();
    let place = tempfile::tempdir().unwrap();
    let session = fixture.update(cx, |this, window, cx| {
        let session = cx.new(|_| Session::offline_guest(place.path()));
        this.use_session(session.clone(), window, cx);
        session
    });
    let welcome = Message::Welcome {
        // Names from others must not lead elsewhere.
        project: "../Thesis".into(),
        id: host.id(),
        you: 3,
        main: Some("main.txt".into()),
        role: Role::Editor,
        is_server: false,
    };
    deliver(&fixture, &session, welcome, cx);
    for message in host.text_messages().unwrap() {
        deliver(&fixture, &session, message, cx);
    }
    let people = [(0, "Ada"), (3, "Me")].map(|(id, name)| Person {
        id,
        name: name.into(),
        role: Role::Editor,
    });
    deliver(&fixture, &session, Message::Ready, cx);
    deliver(&fixture, &session, Message::People(people.to_vec()), cx);

    let root = place.path().canonicalize().unwrap().join("Thesis");
    fixture.workspace.read_with(cx, |this, cx| {
        assert_eq!(this.folder.as_ref(), Some(&root));
        assert_eq!(this.active_path(cx), Some(root.join("main.txt")));
        assert_eq!(session.read(cx).stage(), &Stage::Live);
    });
    session.update(cx, |it, _| it.sent());
    fixture.type_text("oh ", cx);
    let sent = session.update(cx, |it, _| it.sent());
    let mut text =
        SharedText::from_snapshot(&host.text(main).unwrap().snapshot().unwrap()).unwrap();
    for message in sent {
        if let Message::Update { update, .. } = message {
            text.import(&update).unwrap();
        }
    }
    assert_eq!(text.text(), "oh hello");

    // The copy stays when the host leaves.
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |it, cx| {
            it.deliver(Event::Ended("over".into()), window, cx)
        });
    });
    fixture
        .workspace
        .read_with(cx, |this, _| assert!(this.sharing.session.is_none()));
    assert!(root.join("main.txt").exists());
    // It came from others, so it stays a shared project, but the folder
    // that was open before is still the user's own.
    fixture.workspace.read_with(cx, |this, cx| {
        assert!(this.is_shared(cx));
        let from_others = &cx.global::<Settings>().from_others;
        assert!(!from_others.iter().any(|it| {
            fixture
                .folder
                .path()
                .canonicalize()
                .unwrap()
                .starts_with(it)
        }));
    });
}

/// Shares the folder of the fixture, with one guest and no network.
fn share(fixture: &Fixture, cx: &mut TestAppContext) -> Entity<Session> {
    fixture.update(cx, |this, window, cx| {
        let root = this.folder.clone().unwrap();
        let session = cx.new(|_| Session::offline(&root, &[]));
        this.use_session(session.clone(), window, cx);
        session
    })
}

#[gpui_kit::test]
fn changes_by_other_programs_reach_others_at_once(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one"), ("b.txt", "two")], cx);
    let session = share(&fixture, cx);
    session.update(cx, |it, _| it.sent());
    let folder = fixture.folder.path().canonicalize().unwrap();
    let outside = |paths: Vec<PathBuf>, came_or_went, cx: &mut TestAppContext| {
        let changes = watch::Changes {
            paths,
            came_or_went,
            ..watch::Changes::default()
        };
        fixture.update(cx, |this, window, cx| {
            this.take_outside_changes(changes, window, cx)
        });
        session.update(cx, |it, _| it.sent())
    };

    fs::write(folder.join("a.txt"), "one more").unwrap();
    let sent = outside(vec![folder.join("a.txt")], false, cx);
    assert!(
        sent.iter().any(|it| matches!(it, Message::Update { .. })),
        "{sent:?}"
    );

    fs::rename(folder.join("b.txt"), folder.join("c.txt")).unwrap();
    let paths = vec![folder.join("b.txt"), folder.join("c.txt")];
    let sent = outside(paths, true, cx);
    assert!(
        matches!(&sent[..], [Message::Moved { path, .. }] if path == "c.txt"),
        "{sent:?}"
    );

    fs::remove_file(folder.join("c.txt")).unwrap();
    let sent = outside(vec![folder.join("c.txt")], true, cx);
    assert!(matches!(&sent[..], [Message::Removed { .. }]), "{sent:?}");
}

#[gpui_kit::test]
fn the_host_hands_the_session_over(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one")], cx);
    let session = share(&fixture, cx);
    session.update(cx, |it, _| it.sent());
    session.update(cx, |it, cx| it.hand_over_to(1, cx));
    let sent = session.update(cx, |it, _| it.sent());
    assert!(
        matches!(&sent[..], [Message::HandOver { roles }] if roles.is_empty()),
        "{sent:?}"
    );
    assert!(session.read_with(cx, |it, _| it.is_handing_over()));
    // Only the one who was asked says where it goes on.
    let elsewhere = Message::NewHost {
        invite: "elsewhere".into(),
    };
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |session, cx| {
            let message = elsewhere.clone();
            session.deliver(Event::Message { from: 2, message }, window, cx);
        });
    });
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    fixture
        .workspace
        .read_with(cx, |this, _| assert!(this.sharing.session.is_some()));
    deliver(&fixture, &session, elsewhere, cx);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    // We follow, which this made-up invite does not allow.
    fixture.workspace.read_with(cx, |this, _| {
        assert!(this.status.starts_with("Cannot follow"), "{}", this.status);
    });
}

#[gpui_kit::test]
fn an_editor_takes_over_and_lets_the_others_in(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let theirs = tempfile::tempdir().unwrap();
    fs::write(theirs.path().join("main.txt"), "hello").unwrap();
    let host = SharedProject::share(theirs.path(), &[], None).unwrap();
    let place = tempfile::tempdir().unwrap();
    let session = fixture.update(cx, |this, window, cx| {
        let session = cx.new(|_| Session::offline_guest(place.path()));
        this.use_session(session.clone(), window, cx);
        session
    });
    let welcome = Message::Welcome {
        project: "Thesis".into(),
        id: host.id(),
        you: 3,
        main: Some("main.txt".into()),
        role: Role::Editor,
        is_server: false,
    };
    deliver(&fixture, &session, welcome, cx);
    for message in host.text_messages().unwrap() {
        deliver(&fixture, &session, message, cx);
    }
    deliver(&fixture, &session, Message::Ready, cx);
    assert!(!session.read_with(cx, |it, _| it.is_host()));

    let bob: ream_collab::PersonKey = format!("58{}", "66".repeat(31)).parse().unwrap();
    let roles = vec![
        (Some(bob), "Bob".into(), Role::Viewer),
        (None, "Cy".into(), Role::Editor),
    ];
    deliver(&fixture, &session, Message::HandOver { roles }, cx);
    assert!(session.read_with(cx, |it, _| it.is_host()));
    let asks = |peer, name: &str, key, secret| Event::Asks {
        peer,
        name: name.into(),
        key,
        secret,
    };
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |session, cx| {
            // Bob keeps his role, also if he says another name. Cy has no key.
            session.deliver(asks(7, "Cy", Some(bob), Some(usize::MAX)), window, cx);
            session.deliver(asks(8, "Cy", None, Some(usize::MAX)), window, cx);
            // A stranger with an old invite has to ask.
            session.deliver(asks(9, "Cy", None, Some(0)), window, cx);
            // Only those let in join.
            for peer in [7, 8] {
                session.deliver(Event::Joined(peer), window, cx);
            }
        });
    });
    session.read_with(cx, |it, _| {
        let people: Vec<_> = it.people().iter().map(|it| (it.id, it.role)).collect();
        assert_eq!(
            people,
            [(0, Role::Editor), (7, Role::Viewer), (8, Role::Editor)]
        );
        assert_eq!(it.asking()[0].id, 9);
    });
}

#[gpui_kit::test]
fn the_host_ignores_what_viewers_change(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one")], cx);
    let session = share(&fixture, cx);
    let (id, mut text) = session.read_with(cx, |it, _| {
        let project = it.project();
        let id = project.id_of(&project.root().join("a.txt")).unwrap();
        let snapshot = project.text(id).unwrap().snapshot().unwrap();
        (id, SharedText::from_snapshot(&snapshot).unwrap())
    });
    let shared = |cx: &mut TestAppContext| {
        session.read_with(cx, |it, _| it.project().text(id).unwrap().text())
    };
    session.update(cx, |it, cx| it.set_role(1, Role::Viewer, cx));
    let sent = session.update(cx, |it, _| it.sent());
    assert!(sent.contains(&Message::Role(Role::Viewer)));

    // Typed before the guest knew.
    let edit = typed(&mut text, id, TextEdit::new(3..3, " two"));
    deliver(&fixture, &session, edit, cx);
    assert_eq!(shared(cx), "one two");
    deliver(&fixture, &session, Message::Role(Role::Viewer), cx);
    session.update(cx, |it, _| it.sent());
    let edit = typed(&mut text, id, TextEdit::new(0..0, "no "));
    deliver(&fixture, &session, edit, cx);
    deliver(&fixture, &session, Message::Removed { id }, cx);
    let path = "b.txt".to_string();
    deliver(&fixture, &session, Message::Moved { id, path }, cx);
    assert_eq!(shared(cx), "one two");
    assert_eq!(session.update(cx, |it, _| it.sent()), []);

    // A guest cannot make themselves an editor, but the host can.
    deliver(&fixture, &session, Message::Role(Role::Editor), cx);
    deliver(&fixture, &session, Message::Removed { id }, cx);
    assert_eq!(shared(cx), "one two");
    session.update(cx, |it, cx| it.set_role(1, Role::Editor, cx));
    deliver(&fixture, &session, Message::Removed { id }, cx);
    session.read_with(cx, |it, _| assert!(it.project().text(id).is_none()));
}

#[gpui_kit::test]
fn viewers_see_changes_and_make_none(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let theirs = tempfile::tempdir().unwrap();
    for name in ["main.txt", "other.txt"] {
        fs::write(theirs.path().join(name), "hello").unwrap();
    }
    let host = SharedProject::share(theirs.path(), &[], None).unwrap();
    let id = host.id_of(&theirs.path().join("main.txt")).unwrap();
    let place = tempfile::tempdir().unwrap();
    let session = fixture.update(cx, |this, window, cx| {
        let session = cx.new(|_| Session::offline_guest(place.path()));
        this.use_session(session.clone(), window, cx);
        session
    });
    let welcome = Message::Welcome {
        project: "Thesis".into(),
        id: host.id(),
        you: 3,
        main: Some("main.txt".into()),
        role: Role::Viewer,
        is_server: false,
    };
    deliver(&fixture, &session, welcome, cx);
    for message in host.text_messages().unwrap() {
        deliver(&fixture, &session, message, cx);
    }
    deliver(&fixture, &session, Message::Ready, cx);
    session.update(cx, |it, _| it.sent());

    let text = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        })
    };
    let changes = |cx: &mut TestAppContext| {
        let mut sent = session.update(cx, |it, _| it.sent());
        sent.retain(|it| !matches!(it, Message::Caret(_)));
        sent
    };
    fixture.type_text("x", cx);
    fixture.press(key!("z"), cx);
    assert_eq!((text(cx).as_str(), changes(cx)), ("hello", vec![]));
    let snapshot = host.text(id).unwrap().snapshot().unwrap();
    let mut copy = SharedText::from_snapshot(&snapshot).unwrap();
    let edit = typed(&mut copy, id, TextEdit::new(5..5, " you"));
    deliver(&fixture, &session, edit, cx);
    assert_eq!(text(cx), "hello you");
    let root = place.path().canonicalize().unwrap().join("Thesis");
    fixture.update(cx, |this, window, cx| {
        let naming = Naming::Rename(root.join("main.txt"));
        assert!(this.apply_name(&naming, "new.txt", window, cx).is_err());
    });

    // What another program changed is set aside.
    fs::write(root.join("other.txt"), "mine").unwrap();
    fixture.update(cx, |this, window, cx| {
        this.open_path(&root.join("other.txt"), window, cx);
    });
    cx.run_until_parked();
    assert_eq!((text(cx).as_str(), changes(cx)), ("hello", vec![]));
    assert_eq!(
        fs::read_to_string(root.join("other 2.txt")).unwrap(),
        "mine"
    );

    // The host lets us edit.
    deliver(&fixture, &session, Message::Role(Role::Editor), cx);
    fixture.type_text("x", cx);
    assert_eq!(text(cx), "xhello");
    assert!(
        changes(cx)
            .iter()
            .any(|it| matches!(it, Message::Update { .. }))
    );
}

#[gpui_kit::test]
fn following_leads_to_the_caret_of_someone_else(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one"), ("b.txt", "one two")], cx);
    fixture.open("a.txt", cx);
    let session = share(&fixture, cx);
    let caret_at = |offset: usize, cx: &mut TestAppContext| {
        let caret = session.read_with(cx, |it, _| {
            let project = it.project();
            let file = project.id_of(&project.root().join("b.txt")).unwrap();
            let anchor = project.text(file).unwrap().anchor(offset).unwrap();
            Caret {
                person: 1,
                place: Some(ream_collab::Place {
                    file,
                    head: anchor.clone(),
                    anchor,
                }),
            }
        });
        deliver(&fixture, &session, Message::Caret(caret), cx);
        cx.run_until_parked();
    };
    let here = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            (document.title(), document.editor.read(cx).caret(cx).0)
        })
    };
    caret_at(3, cx);
    assert_eq!(here(cx), ("a.txt".into(), 0));
    fixture.update(cx, |this, window, cx| this.follow(Some(1), window, cx));
    cx.run_until_parked();
    assert_eq!(here(cx), ("b.txt".into(), 3));
    session.update(cx, |it, _| it.sent());
    caret_at(7, cx);
    assert_eq!(here(cx), ("b.txt".into(), 7));
    // Nobody sees a second caret there.
    let sent = session.update(cx, |it, _| it.sent());
    let ours =
        |it: &Message| matches!(it, Message::Caret(it) if it.person == 0 && it.place.is_some());
    assert!(!sent.iter().any(ours));

    // Typing ends it.
    fixture.type_text("!", cx);
    caret_at(0, cx);
    assert_eq!(here(cx), ("b.txt".into(), 8));
    assert!(session.update(cx, |it, _| it.sent()).iter().any(ours));
}

#[gpui_kit::test]
fn circles_lead_to_the_others(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one"), ("parts/b.txt", "one two")], cx);
    fixture.open("a.txt", cx);
    let session = share(&fixture, cx);
    let about = |cx: &mut TestAppContext| {
        session.read_with(cx, |it, _| {
            let guest = it.people().iter().find(|it| it.id == 1).unwrap();
            sharing::whereabouts(guest, it).to_string()
        })
    };
    let here = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            (document.title(), document.editor.read(cx).caret(cx).0)
        })
    };
    let click = |cx: &mut TestAppContext| {
        cx.update_window(fixture.window, |_, window, cx| {
            window.render_frame(cx);
            window.click(("face", 1u64), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // Nobody knows where they are yet.
    assert_eq!(about(cx), "Guest is here");
    click(cx);
    assert_eq!(here(cx), ("a.txt".into(), 0));

    let caret = session.read_with(cx, |it, _| {
        let project = it.project();
        let path = project.root().join("parts").join("b.txt");
        let file = project.id_of(&path).unwrap();
        let anchor = project.text(file).unwrap().anchor(3).unwrap();
        let place = ream_collab::Place {
            file,
            head: anchor.clone(),
            anchor,
        };
        Caret {
            person: 1,
            place: Some(place),
        }
    });
    deliver(&fixture, &session, Message::Caret(caret), cx);
    let file = Path::new("parts").join("b.txt");
    let expected = format!("Guest is in {}. Click to go there.", file.display());
    assert_eq!(about(cx), expected);
    click(cx);
    assert_eq!(here(cx), ("b.txt".into(), 3));
    let left = unreachable(&fixture, cx);
    assert!(left.is_empty(), "{left:#?}");
}

#[gpui_kit::test]
fn people_in_a_session_can_talk(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one")], cx);
    let session = share(&fixture, cx);
    let remark = |person, name: &str, text: &str| Remark {
        person,
        name: name.into(),
        text: text.into(),
    };
    session.update(cx, |it, _| it.sent());
    // Nobody can speak for others.
    let forged = remark(0, "Host", " hi\u{7}\nthere ");
    deliver(&fixture, &session, Message::Remark(forged), cx);
    let expected = remark(1, "Guest", "hi\nthere");
    let sent = session.update(cx, |it, _| it.sent());
    assert_eq!(sent, [Message::Remark(expected.clone())]);
    let chat = fixture.workspace.read_with(cx, |this, _| {
        this.sharing.session.as_ref().unwrap().chat.clone()
    });
    chat.read_with(cx, |it, cx| assert_eq!(it.unseen(cx), 1));

    fixture.update(cx, |this, window, cx| this.toggle_session_chat(window, cx));
    fixture.type_text("hello", cx);
    fixture.press("enter", cx);
    chat.read_with(cx, |it, cx| assert_eq!(it.unseen(cx), 0));
    session.read_with(cx, |it, _| {
        assert_eq!(it.remarks(), [expected, remark(0, "Host", "hello")]);
    });
    deliver(
        &fixture,
        &session,
        Message::Remark(remark(1, "", " \n")),
        cx,
    );
    session.read_with(cx, |it, _| assert_eq!(it.remark_count(), 2));
    assert_eq!(fixture.disk("a.txt"), "one");
}

#[gpui_kit::test]
fn projects_can_ask_for_versions(cx: &mut TestAppContext) {
    let wanted = "[versions]\ntypst = \"0.1.0\"\n";
    let files = [("a.typ", "Hello"), ("ream.toml", wanted)];
    let fixture = Fixture::new(&files, cx);
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    let preview = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            let preview = this.active_preview(cx).unwrap();
            let preview = preview.read(cx);
            (
                preview.is_live(),
                preview.page_count(),
                preview.status.to_string(),
            )
        })
    };
    // Another version must not be used silently.
    let (is_live, pages, status) = preview(cx);
    assert_eq!((is_live, pages), (false, 0));
    assert!(status.contains("typst 0.1.0 is not installed"), "{status}");

    // Saving the file is enough to change it.
    fixture.open("ream.toml", cx);
    fixture.press(key!("a"), cx);
    fixture.type_text("# nothing", cx);
    fixture.press(key!("s"), cx);
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    let (is_live, pages, _) = preview(cx);
    assert_eq!((is_live, pages), (true, 1));
}

#[gpui_kit::test]
fn friends_are_kept_and_recognized(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one")], cx);
    let session = share(&fixture, cx);
    let key: ream_collab::PersonKey = format!("58{}", "66".repeat(31)).parse().unwrap();
    let describe =
        |cx: &mut TestAppContext| cx.update(|cx| friends::describe(session.read(cx).key_of(2), cx));
    let asks = |peer, key| Event::Asks {
        peer,
        name: "Ada".into(),
        key,
        secret: None,
    };
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |it, cx| {
            it.deliver(asks(2, Some(key)), window, cx);
            it.deliver(asks(3, None), window, cx);
            it.deliver(Event::Joined(2), window, cx);
            it.deliver(Event::Joined(3), window, cx);
            // Someone who will not be the same next time.
            assert_eq!(it.as_friend(3), None);
        });
    });
    assert_eq!(describe(cx), "Not in your friends list");
    let friend = session.read_with(cx, |it, _| it.as_friend(2)).unwrap();
    assert_eq!((friend.key, friend.name.as_str()), (key, "Ada"));
    cx.update(|cx| Settings::update(cx, |it| it.friends.push(friend)));
    assert_eq!(describe(cx), "Your friend Ada");

    // A friend who got a relay of their own is still found.
    let relay = ream_collab::relay_address("relay.example.org").ok();
    fixture.update(cx, |_, window, cx| {
        session.update(cx, |it, cx| {
            let (host, relay) = (Some(key), relay.clone());
            it.deliver(Event::Admitted { host, relay }, window, cx);
        });
    });
    cx.update(|cx| assert_eq!(cx.global::<Settings>().friends[0].relay, relay));
}

/// Comments on the text that is selected.
fn comment(fixture: &Fixture, text: &str, cx: &mut TestAppContext) {
    fixture.press(key!("alt-m"), cx);
    cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    fixture.type_text(text, cx);
    let panel = fixture.update(cx, |this, _, _| this.comments.panel.clone().unwrap());
    cx.update_window(fixture.window, |_, window, cx| {
        panel.update(cx, |it, cx| it.submit(window, cx));
    })
    .unwrap();
    fixture.update(cx, |this, window, cx| {
        let editor = this.active_document().unwrap().read(cx).editor.clone();
        window.focus(&editor.focus_handle(cx), cx);
    });
}

/// The commented text in the open file.
fn marked(fixture: &Fixture, cx: &mut TestAppContext) -> Vec<String> {
    fixture.workspace.read_with(cx, |this, cx| {
        let editor = this.active_document().unwrap().read(cx).editor.read(cx);
        let text = editor.text();
        let marks = editor.comments().iter();
        marks.map(|it| text[it.1.clone()].to_string()).collect()
    })
}

#[gpui_kit::test]
fn comments_stay_with_their_text(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one\ntwo\n"), ("b.txt", "bee")], cx);
    fixture.open("a.txt", cx);
    comment(&fixture, "Why one?", cx);
    assert_eq!(marked(&fixture, cx), ["one"]);
    let saved = || ream_collab::comments::Comments::load(fixture.folder.path()).unwrap();
    assert_eq!(saved().all()[0].notes[0].text, "Why one?");

    // Typing in front of it, then saving, opening again and renaming.
    fixture.press("home", cx);
    fixture.type_text("number ", cx);
    assert_eq!(marked(&fixture, cx), ["one"]);
    assert_eq!(saved().all()[0].start, 0);
    fixture.press(key!("s"), cx);
    assert_eq!(saved().all()[0].start, 7);
    fixture.press(key!("w"), cx);
    let path = |name: &str| fixture.folder.path().canonicalize().unwrap().join(name);
    fs::rename(path("a.txt"), path("c.txt")).unwrap();
    fixture.update(cx, |this, window, cx| {
        this.follow_rename(&path("a.txt"), &path("c.txt"), window, cx);
    });
    fixture.open("b.txt", cx);
    assert!(marked(&fixture, cx).is_empty());
    fixture.open("c.txt", cx);
    assert_eq!(marked(&fixture, cx), ["one"]);

    // Its text can be deleted and come back.
    fixture.press(key!("a"), cx);
    fixture.press("backspace", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(marked(&fixture, cx), [""]);
    fixture.press(key!("z"), cx);
    fixture.press(key!("s"), cx);
    assert_eq!(marked(&fixture, cx), ["one"]);

    let id = saved().all()[0].id;
    fixture.update(cx, |this, _, cx| {
        this.change_comment(id, State::Resolved, cx);
    });
    assert!(marked(&fixture, cx).is_empty());
    assert_eq!(saved().all()[0].state, State::Resolved);
}

#[gpui_kit::test]
fn comments_reach_everyone(cx: &mut TestAppContext) {
    use ream_collab::comments::{Comment, Note};

    let fixture = Fixture::new(&[("a.txt", "one two")], cx);
    let session = share(&fixture, cx);
    fixture.open("a.txt", cx);
    session.update(cx, |it, _| it.sent());
    comment(&fixture, "Ours", cx);
    let comments = |messages: Vec<Message>| -> Vec<Comment> {
        let comments = messages.into_iter().filter_map(|it| match it {
            Message::Comments(comments) => Some(comments),
            _ => None,
        });
        comments.flatten().collect()
    };
    let sent = comments(session.update(cx, |it, _| it.sent()));
    assert_eq!(sent[0].notes[0].text, "Ours");

    // Someone who can only view may comment, in their own name.
    session.update(cx, |it, cx| it.set_role(1, Role::Viewer, cx));
    let note = Note::new("Host", "Theirs").unwrap();
    let theirs = Comment::new("a.txt".into(), 4, "two", note);
    deliver(&fixture, &session, Message::Comments(vec![theirs]), cx);
    assert_eq!(marked(&fixture, cx), ["one two", "two"]);
    let sent = comments(session.update(cx, |it, _| it.sent()));
    assert_eq!(sent[0].notes[0].author, "Guest");
    let mut removed = sent[0].clone();
    removed.set_state(State::Removed);
    deliver(&fixture, &session, Message::Comments(vec![removed]), cx);
    assert_eq!(marked(&fixture, cx).len(), 2);
    assert!(comments(session.update(cx, |it, _| it.sent())).is_empty());
}

#[gpui_kit::test]
fn files_that_are_not_text_open_in_a_viewer(cx: &mut TestAppContext) {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"/>"#;
    let fixture = Fixture::new(&[("a.typ", "Text"), ("b.svg", svg), ("bad.pdf", "no")], cx);
    let png = include_bytes!("../../icon/ream-256.png");
    fs::create_dir(fixture.folder.path().join("img")).unwrap();
    fs::write(fixture.folder.path().join("img/logo.png"), png).unwrap();
    fs::write(fixture.folder.path().join("data.bin"), [0xff, 0xfe, 0]).unwrap();
    let state = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.shown_viewer().map(|it| it.read(cx).state())
        })
    };
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    fixture.open("img/logo.png", cx);
    assert_eq!(state(cx), Some((Some((256., 256.)), 1, None)));
    fixture.open("b.svg", cx);
    assert_eq!(state(cx), Some((Some((30., 20.)), 1, None)));
    fixture.press(key!("="), cx);
    fixture.open("data.bin", cx);
    assert_eq!(state(cx), Some((None, 0, None)));
    fixture.open("bad.pdf", cx);
    assert!(state(cx).unwrap().2.unwrap().contains("Cannot show"));

    // Another program draws the picture again.
    let wide = svg.replace("30", "70");
    fs::write(fixture.folder.path().join("b.svg"), wide).unwrap();
    fixture.open("b.svg", cx);
    fixture.update(cx, |this, window, cx| {
        this.look_for_outside_changes(window, cx)
    });
    assert_eq!(state(cx).unwrap().0, Some((70., 20.)));

    // Closing leads from one to the next, and then to the document.
    for _ in 0..3 {
        fixture.press(key!("w"), cx);
    }
    assert_eq!(state(cx).unwrap().0, Some((256., 256.)));
    fixture.update(cx, Workspace::insert_shown);
    assert_eq!(state(cx), None);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("a.typ"), "#image(\"img/logo.png\")\nText");
}

#[gpui_kit::test]
fn shortcuts_change_the_text(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.tex", "one\ntwo"), ("b.typ", "bee")], cx);
    fixture.open("a.tex", cx);
    let text = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            document.editor.read(cx).text()
        })
    };
    fixture.press(key!("/"), cx);
    assert_eq!(text(cx), "% one\ntwo");
    fixture.press(key!("/"), cx);
    fixture.press("alt-down", cx);
    assert_eq!(text(cx), "two\none");
    fixture.press(key!("d"), cx);
    fixture.press(key!("b"), cx);
    assert_eq!(text(cx), "two\n\\textbf{one}");
    fixture.press(key!("z"), cx);
    assert!(!text(cx).contains("textbf"));

    fixture.press(key!("a"), cx);
    fixture.type_text("\\begin{itemize}", cx);
    fixture.press("enter", cx);
    fixture.type_text("x", cx);
    assert_eq!(text(cx), "\\begin{itemize}\n  \\item x\n\\end{itemize}");

    fixture.open("b.typ", cx);
    fixture.press(key!("/"), cx);
    assert_eq!(text(cx), "// bee");
    fixture.press("ctrl-tab", cx);
    assert!(text(cx).starts_with("\\begin"));
    fixture.press("ctrl-g", cx);
    fixture.type_text("2", cx);
    fixture.press("enter", cx);
    let line = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        document.editor.read(cx).caret(cx).1
    });
    assert_eq!(line, 2);
}

#[gpui_kit::test]
fn completes_without_a_server(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.tex", ""), ("b.tex", "\\label{sec:bee}")], cx);
    fixture.open("a.tex", cx);
    fixture.type_text("\\ref{", cx);
    fixture.type_text("b", cx);
    cx.run_until_parked();
    fixture.press("enter", cx);
    let text = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        document.editor.read(cx).text()
    });
    assert!(text.starts_with("\\ref{sec:bee"), "{text}");
}

#[gpui_kit::test]
fn a_comment_floats_beside_its_text(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "one two")], cx);
    fixture.open("a.txt", cx);
    comment(&fixture, "Why?", cx);
    let ids = vec![fixture.update(cx, |this, _, _| this.comments.all.all()[0].id)];
    let mut after = |pointed: Pointed, milliseconds| {
        fixture.update(cx, |this, _, cx| this.on_pointed(&pointed, cx));
        cx.executor()
            .advance_clock(Duration::from_millis(milliseconds));
        cx.run_until_parked();
        fixture.update(cx, |this, _, _| this.popup_shows())
    };
    let here = || Pointed::At(About::Comments(ids.clone()), Default::default());
    assert_eq!(after(here(), 100), None);
    assert_eq!(after(Pointed::Nothing, 1000), None);
    assert_eq!(after(here(), 1000), Some(1));
    assert_eq!(after(Pointed::Nothing, 100), Some(1));
    assert_eq!(after(here(), 1000), Some(1));
    assert_eq!(after(Pointed::Busy, 0), None);
}

#[gpui_kit::test]
fn the_start_page_leads_to_a_document(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, window, cx| {
        this.folder = None;
        assert!(this.is_start_page());
        this.new_document(window, cx);
        assert!(!this.is_start_page());
        let text = |this: &Workspace, cx: &App| this.active_document().unwrap().read(cx).text(cx);
        assert_eq!(
            text(this, cx),
            format!("{}{WELCOME}", super::start::typst_document())
        );
        this.new_document(window, cx);
        assert_eq!(text(this, cx), super::start::typst_document());
    });
}

#[gpui_kit::test]
fn the_start_page_has_more_to_it(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, window, cx| {
        this.folder = None;
        window.focus(&this.focus, cx);
    });
    let typewriter =
        |cx: &mut TestAppContext| fixture.update(cx, |this, _, _| this.start.typewriter);
    for key in "up up down down left right left right b a".split(' ') {
        fixture.press(key, cx);
    }
    assert!(typewriter(cx));
    fixture.press("escape", cx);
    assert!(!typewriter(cx));
    // Not while writing.
    fixture.update(cx, |this, window, cx| this.new_document(window, cx));
    for key in "up up down down left right left right b a".split(' ') {
        fixture.press(key, cx);
    }
    assert!(!typewriter(cx));
}

#[gpui_kit::test]
fn some_documents_are_just_the_right_size(cx: &mut TestAppContext) {
    let text = "#for i in range(500) { [x]; if i < 499 { pagebreak() } }\n";
    let fixture = Fixture::new(&[("main.typ", text)], cx);
    fixture.open("main.typ", cx);
    fixture.finish_build(cx);
    let status = fixture.update(cx, |this, _, _| this.status.clone());
    assert_eq!(status, "That's a full ream.");
}

#[gpui_kit::test]
fn recent_projects_are_remembered(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let first = fixture.folder.path().canonicalize().unwrap();
    let other = tempfile::tempdir().unwrap();
    let second = other.path().canonicalize().unwrap();
    let open = |folder: &Path, cx: &mut TestAppContext| {
        let folder = folder.to_path_buf();
        fixture.update(cx, |this, window, cx| this.open_folder(folder, window, cx));
    };
    let recent = |cx: &mut TestAppContext| cx.update(|cx| recent::existing(cx));
    open(&second, cx);
    assert_eq!(recent(cx), [second.clone(), first.clone()]);
    open(&first, cx);
    assert_eq!(recent(cx), [first.clone(), second]);
    other.close().unwrap();
    assert_eq!(recent(cx), [first]);
}

#[gpui_kit::test]
fn recent_folders_are_in_the_file_menu(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let first = fixture.folder.path().canonicalize().unwrap();
    let other = tempfile::tempdir().unwrap();
    let second = other.path().canonicalize().unwrap();
    let in_menu = |cx: &mut TestAppContext| {
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        fixture.update(cx, |this, _, _| {
            this.menu_state
                .as_ref()
                .map(|it| it.recent.clone())
                .unwrap_or_default()
        })
    };
    let folder = second.clone();
    fixture.update(cx, |this, window, cx| this.open_recent(folder, window, cx));
    assert_eq!(
        fixture.update(cx, |this, _, _| this.folder.clone()),
        Some(second.clone())
    );
    // Not the folder that is open.
    assert_eq!(in_menu(cx), std::slice::from_ref(&first));
    fixture.update(cx, |this, _, cx| this.clear_recent(cx));
    assert!(in_menu(cx).is_empty());
    // One that is gone is forgotten.
    let gone = first.join("gone");
    fixture.update(cx, |this, window, cx| this.open_recent(gone, window, cx));
    assert_eq!(
        fixture.update(cx, |this, _, _| this.folder.clone()),
        Some(second)
    );
}

#[gpui_kit::test]
fn included_files_open_on_a_click(cx: &mut TestAppContext) {
    let main = "\\documentclass{report}\n\\begin{document}\n\\input{chapters/one}\n\\include{gone}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main), ("chapters/one.tex", "One")], cx);
    fixture.open("main.tex", cx);
    let follow = |line: &str, cx: &mut TestAppContext| {
        let line = line.to_owned();
        fixture.update(cx, |this, window, cx| {
            let document = this.active_document().unwrap().clone();
            this.follow_include(&document, &line, window, cx);
            let document = this.active_document().unwrap().read(cx);
            (
                document.path().map(Path::to_path_buf),
                this.status.to_string(),
            )
        })
    };
    let (path, _) = follow("\\input{chapters/one}", cx);
    assert!(path.unwrap().ends_with("chapters/one.tex"));
    fixture.open("main.tex", cx);
    let (path, status) = follow("\\include{gone}", cx);
    assert!(path.unwrap().ends_with("main.tex"));
    assert!(status.contains("gone.tex"), "{status}");
}

/// Presses the left button on a line of the open document, from 1.
fn click_line(fixture: &Fixture, line: usize, with_ctrl: bool, cx: &mut TestAppContext) {
    let editor = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).editor.clone()
    });
    cx.update_window(fixture.window, |_, window, cx| {
        window.render_frame(cx);
        let modifiers = if with_ctrl {
            Modifiers::secondary_key(cx)
        } else {
            Modifiers::none()
        };
        let position = editor.read(cx).position_of_line(line, cx);
        for event in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }),
        ] {
            window.dispatch_event(event, cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_click_with_ctrl_shows_the_place_in_the_preview(cx: &mut TestAppContext) {
    let main = "= First\n#pagebreak()\n#include \"part.typ\"\n= Last";
    let files = [
        ("main.typ", main),
        ("part.typ", "Inner\n#pagebreak()\nDeep"),
    ];
    let fixture = Fixture::new(&files, cx);
    fixture.open("main.typ", cx);
    fixture.finish_build(cx);
    let marked = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| {
            let preview = this.active_preview(cx).unwrap();
            preview.read(cx).marker_page()
        })
    };
    let title = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| {
            this.active_document().unwrap().read(cx).title().to_string()
        })
    };
    click_line(&fixture, 4, false, cx);
    assert_eq!(marked(cx), None);
    click_line(&fixture, 4, true, cx);
    assert_eq!(marked(cx), Some(2));
    // The caret goes along.
    let caret = fixture.update(cx, |this, _, cx| {
        let document = this.active_document().unwrap().read(cx);
        document.editor.read(cx).caret(cx).1
    });
    assert_eq!(caret, 4);
    // A line that includes a file still opens it, and from there the same
    // preview shows the place.
    click_line(&fixture, 3, true, cx);
    assert_eq!(title(cx), "part.typ");
    fixture.finish_build(cx);
    click_line(&fixture, 1, true, cx);
    assert_eq!(marked(cx), Some(1));
}

#[gpui_kit::test]
fn another_folder_closes_the_files_of_the_first(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("main.typ", "= First"), ("notes.typ", "x")], cx);
    fixture.open("main.typ", cx);
    fixture.open("notes.typ", cx);
    // A file from elsewhere stays open.
    let elsewhere = tempfile::tempdir().unwrap();
    let loose = elsewhere.path().join("loose.typ");
    fs::write(&loose, "loose").unwrap();
    fixture.update(cx, |this, window, cx| this.open_path(&loose, window, cx));
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("main.typ"), "= Second").unwrap();
    let second = other.path().to_path_buf();
    fixture.update(cx, |this, window, cx| {
        this.change_folder(second, window, cx, |_, _, _| {})
    });
    let first = fixture.folder.path().canonicalize().unwrap();
    let (folder, paths) = fixture.update(cx, |this, _, cx| {
        let paths: Vec<_> = this
            .tabs
            .documents
            .iter()
            .filter_map(|it| it.document.read(cx).path().map(Path::to_path_buf))
            .collect();
        (this.folder.clone(), paths)
    });
    assert_eq!(folder, Some(other.path().canonicalize().unwrap()));
    assert!(paths.iter().all(|it| !it.starts_with(&first)), "{paths:?}");
    assert!(
        paths.iter().any(|it| it.ends_with("loose.typ")),
        "{paths:?}"
    );
}

#[gpui_kit::test]
fn tables_and_fonts_have_viewers(cx: &mut TestAppContext) {
    let files = [
        ("a.typ", "x"),
        ("t.csv", "a,b\n1,2\n3,4\n"),
        ("new.csv", ""),
    ];
    let fixture = Fixture::new(&files, cx);
    fs::write(fixture.folder.path().join("bad.ttf"), "no").unwrap();
    fixture.open("a.typ", cx);
    fixture.open("t.csv", cx);
    let size = fixture.workspace.read_with(cx, |this, cx| {
        this.shown_viewer().unwrap().read(cx).table_size()
    });
    assert_eq!(size, Some((3, 2)));
    fixture.update(cx, Workspace::insert_shown);
    fixture.press(key!("s"), cx);
    assert!(fixture.disk("a.typ").contains("csv(\"t.csv\")"));

    let viewer = |cx: &mut TestAppContext| {
        fixture
            .workspace
            .read_with(cx, |this, _| this.shown_viewer().cloned())
    };
    fixture.open("t.csv", cx);
    let table = viewer(cx).unwrap();
    table.update(cx, |_, cx| cx.emit(crate::viewer::EditAsText));
    cx.run_until_parked();
    assert_eq!(viewer(cx), None);
    assert!(fixture.tabs(cx).contains(&"t.csv".to_string()));

    fixture.open("new.csv", cx);
    assert_eq!(viewer(cx), None);
    fixture.open("bad.ttf", cx);
    let problem = viewer(cx).unwrap().read_with(cx, |it, _| it.state().2);
    assert!(problem.unwrap().contains("cannot read this font"));
}

#[gpui_kit::test]
fn suggestions_leave_places_to_fill_in(cx: &mut TestAppContext) {
    let files = [("a.tex", ""), ("b.tex", "\\label{one}")];
    let fixture = Fixture::new(&files, cx);
    fixture.open("a.tex", cx);
    let text = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        })
    };
    let type_keys = |keys: &str, cx: &mut TestAppContext| {
        for key in keys.chars() {
            fixture.type_text(&key.to_string(), cx);
        }
    };
    type_keys("\\frac", cx);
    fixture.press("enter", cx);
    assert_eq!(text(cx), "\\frac{}{}");
    fixture.type_text("1", cx);
    fixture.press("tab", cx);
    type_keys("\\sqr", cx);
    // Tab takes a suggestion as well.
    fixture.press("tab", cx);
    fixture.type_text("2", cx);
    fixture.press("shift-tab", cx);
    assert_eq!(text(cx), "\\frac{1}{\\sqrt{2}}");
    fixture.press("tab", cx);
    fixture.press("tab", cx);
    fixture.type_text(" ", cx);
    // The names of labels come without asking.
    type_keys("\\re", cx);
    fixture.press("enter", cx);
    fixture.press("enter", cx);
    assert!(text(cx).ends_with("\\ref{one}"), "{}", text(cx));
}

#[gpui_kit::test]
fn files_are_dropped_into_documents(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.tex", "one\n"), ("p.eps", "x")], cx);
    let outside = tempfile::tempdir().unwrap();
    let picture = outside.path().join("new.png");
    fs::write(&picture, "x").unwrap();
    fixture.open("a.tex", cx);
    let drop = |position: gpui_kit::Point<gpui_kit::Pixels>, cx: &mut TestAppContext| {
        let paths = gpui_kit::ExternalPaths([picture.clone()].into_iter().collect());
        for event in [
            gpui_kit::FileDropEvent::Entered { position, paths },
            gpui_kit::FileDropEvent::Pending { position },
            gpui_kit::FileDropEvent::Submit { position },
        ] {
            cx.update_window(fixture.window, |_, window, cx| {
                window.dispatch_event(gpui_kit::PlatformInput::FileDrop(event), cx);
                window.render_frame(cx);
            })
            .unwrap();
        }
        cx.run_until_parked();
    };
    let editor = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).editor.clone()
    });
    let bounds = editor.read_with(cx, |it, cx| it.bounds(cx));
    drop(bounds.center(), cx);
    fixture.press(key!("s"), cx);
    assert_eq!(
        fixture.disk("a.tex"),
        "one\n\\includegraphics[width=\\linewidth]{new.png}"
    );
    assert_eq!(fixture.disk("new.png"), "x");
}

#[gpui_kit::test]
fn the_outline_spans_the_whole_document(cx: &mut TestAppContext) {
    let files = [
        (
            "main.tex",
            "\\documentclass{book}\n\\chapter{One}\n\\input{part}\n\\chapter{Two}",
        ),
        ("part.tex", "\\section{Inner}\n"),
        ("other.tex", "\\section{Alone}"),
    ];
    let fixture = Fixture::new(&files, cx);
    let titles = |cx: &mut TestAppContext| -> Vec<String> {
        fixture.finish_build(cx);
        fixture.workspace.read_with(cx, |this, cx| {
            let headings = this.outline.read(cx).headings.iter();
            headings.map(|it| it.title.clone()).collect()
        })
    };
    fixture.open("main.tex", cx);
    assert_eq!(titles(cx), ["One", "Inner", "Two"]);
    let count = fixture
        .workspace
        .read_with(cx, |this, cx| this.outline.read(cx).count);
    assert_eq!(count.words, 3);
    let inner = fixture
        .workspace
        .read_with(cx, |this, cx| this.outline.read(cx).headings[1].clone());
    fixture.update(cx, |this, window, cx| {
        this.go_to_heading(&inner, window, cx)
    });
    assert!(fixture.tabs(cx).contains(&"part.tex".to_string()));
    fixture.type_text("\\section{Typed}\n", cx);
    assert_eq!(titles(cx), ["One", "Typed", "Inner", "Two"]);
    fixture.open("other.tex", cx);
    assert_eq!(titles(cx), ["Alone"]);
    let mains = |cx: &mut TestAppContext| -> Vec<String> {
        fixture.workspace.read_with(cx, |this, _| {
            let names = this.previews.mains().filter_map(|it| it.file_name());
            let mut names: Vec<_> = names.map(|it| it.display().to_string()).collect();
            names.sort();
            names
        })
    };
    assert_eq!(mains(cx), ["main.tex", "other.tex"]);
    // Until it becomes a part as well.
    fixture.open("main.tex", cx);
    fixture.type_text("%\n\\input{other}\n", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(titles(cx), ["Alone", "One", "Typed", "Inner", "Two"]);
    assert_eq!(mains(cx), ["main.tex"]);
}

#[gpui_kit::test]
fn sources_are_picked_from_a_list(cx: &mut TestAppContext) {
    let sources = "@book{a, title={Cats}, author={Ada B}}\n@book{b, title={Dogs}, author={C and Roe, Eve and D}, year=2001}";
    let fixture = Fixture::new(&[("a.tex", ""), ("s.bib", sources)], cx);
    fixture.open("a.tex", cx);
    let cite = |words: &str, keys: &[&str], cx: &mut TestAppContext| {
        fixture.press(key!("shift-c"), cx);
        fixture.type_text(words, cx);
        for key in keys {
            fixture.press(key, cx);
        }
    };
    cite("eve 2001 dog", &["enter"], cx);
    fixture.type_text(" ", cx);
    cite("", &["down", "up", "down", "down", "enter"], cx);
    fixture.type_text(".", cx);
    cite("", &["enter"], cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("a.tex"), "\\cite{b} \\cite{b}.\\cite{a}");
}

#[gpui_kit::test]
fn names_change_in_all_files(cx: &mut TestAppContext) {
    let files = [
        ("a.tex", "\\ref{x} \\cite{x}"),
        ("b.tex", "\\label{x}\\label{taken}\\ref{x}"),
        ("c.tex", "\\ref{x}, \\ref{x}\n\\ref{x}"),
        ("s.bib", "@book{x, title={x}}"),
    ];
    let fixture = Fixture::new(&files, cx);
    fixture.open("c.tex", cx);
    fixture.type_text("unsaved ", cx);
    fixture.open("a.tex", cx);
    for _ in 0..5 {
        fixture.press("right", cx);
    }
    fixture.press("f2", cx);
    fixture.type_text("taken", cx);
    fixture.press("enter", cx);
    assert_eq!(fixture.disk("a.tex"), files[0].1);
    fixture.press(key!("a"), cx);
    fixture.type_text("new", cx);
    fixture.press("enter", cx);
    assert_eq!(fixture.disk("a.tex"), "\\ref{new} \\cite{x}");
    assert_eq!(
        fixture.disk("b.tex"),
        "\\label{new}\\label{taken}\\ref{new}"
    );
    // This one was not saved before.
    assert_eq!(fixture.disk("c.tex"), files[2].1);
    fixture.open("c.tex", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(
        fixture.disk("c.tex"),
        "unsaved \\ref{new}, \\ref{new}\n\\ref{new}"
    );
    assert_eq!(fixture.disk("s.bib"), files[3].1);
}

#[gpui_kit::test]
fn formatting_is_one_step_to_undo(cx: &mut TestAppContext) {
    let text = "#let  a=1\n= A\n#let  b=2\n";
    let fixture = Fixture::new(&[("a.typ", text)], cx);
    fixture.open("a.typ", cx);
    fixture.press("shift-alt-f", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("a.typ"), "#let a = 1\n= A\n#let b = 2\n");
    fixture.press(key!("z"), cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("a.typ"), text);
}

#[gpui_kit::test]
fn sources_come_into_the_project(cx: &mut TestAppContext) {
    let part = "\\section{Part}\n";
    let files = [
        (
            "main.tex",
            "\\documentclass{article}\n\\begin{document}\n\\input{part}\n\\end{document}\n",
        ),
        ("part.tex", part),
    ];
    let fixture = Fixture::new(&files, cx);
    let other = tempfile::tempdir().unwrap();
    let export = other.path().join("export.bib");
    // In an old encoding.
    fs::write(&export, b"@book{a, title={Caf\xe9}}\n@book{b, title={B}}").unwrap();
    fixture.open("part.tex", cx);
    let import = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, window, cx| {
            this.import_files(std::slice::from_ref(&export), window, cx)
                .unwrap()
        })
    };
    assert_eq!(import(cx), "Sources added to references.bib: 2");
    let bibliography = "@book{a, title={Café}}\n\n@book{b, title={B}}\n";
    assert_eq!(fixture.disk("references.bib"), bibliography);
    let main = fixture.disk("main.tex");
    assert!(
        main.contains("\\bibliography{references}\n\\end{document}"),
        "{main}"
    );
    assert_eq!(
        import(cx),
        "Sources added to references.bib: 0, 2 were there already"
    );
    assert_eq!(fixture.disk("main.tex"), main);

    let new = ream_language::bibliography::entries("@misc{a, title={C}}");
    fixture.update(cx, |this, window, cx| {
        this.picked(picker::Pick::New(new[0].clone()), window, cx);
    });
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("part.tex"), format!("\\cite{{a-2}}{part}"));
    let bibliography = format!("{bibliography}\n@misc{{a-2, title={{C}}}}\n");
    assert_eq!(fixture.disk("references.bib"), bibliography);
}

#[gpui_kit::test]
fn spelling_is_checked_in_the_language_of_the_document(cx: &mut TestAppContext) {
    use ream_language::spelling::Checker;

    let files = [
        ("main.typ", "#set text(lang: \"nl\")\nkat hond\n"),
        ("none.typ", "#set text(lang: \"ja\")\nkat hond\n"),
    ];
    let fixture = Fixture::new(&files, cx);
    fixture.open("main.typ", cx);
    let mistakes = |cx: &mut TestAppContext| {
        fixture.finish_build(cx);
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            document.editor.read(cx).mistakes(cx)
        })
    };
    assert!(mistakes(cx).is_empty());
    cx.update(|cx| {
        let checker = Checker::new("SET UTF-8\n", "1\nkat\n").unwrap();
        Spelling::shared(cx).update(cx, |it, cx| it.insert("nl", checker, cx));
    });
    assert_eq!(mistakes(cx), ["hond"]);
    // A word gets its mark once it is finished. To the end of the text.
    fixture.press(
        if cfg!(target_os = "macos") {
            "cmd-down"
        } else {
            "ctrl-end"
        },
        cx,
    );
    fixture.type_text("\nmuis", cx);
    assert_eq!(mistakes(cx), ["hond"]);
    fixture.type_text(" ", cx);
    assert_eq!(mistakes(cx), ["hond", "muis"]);
    cx.update(|cx| Spelling::shared(cx).update(cx, |it, cx| it.learn("Hond", cx)));
    assert_eq!(mistakes(cx), ["muis"]);
    fixture.press("f7", cx);
    let caret = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        (document.editor.read(cx).caret(cx).0, document.text(cx))
    });
    assert!(caret.1[caret.0..].starts_with("muis"), "{caret:?}");
    fixture.open("none.typ", cx);
    assert!(mistakes(cx).is_empty());
}

#[gpui_kit::test]
fn parts_in_other_languages_are_checked_in_theirs(cx: &mut TestAppContext) {
    use ream_language::spelling::Checker;

    let files = [(
        "main.tex",
        "\\documentclass{article}\\usepackage[dutch,english]{babel}\\begin{document}\n\
         cat dog \\foreignlanguage{dutch}{kat hond} \\foreignlanguage{klingon}{Qapla}\n\
         \\end{document}\n",
    )];
    let fixture = Fixture::new(&files, cx);
    fixture.open("main.tex", cx);
    let mistakes = |cx: &mut TestAppContext| {
        fixture.finish_build(cx);
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            document.editor.read(cx).mistakes(cx)
        })
    };
    cx.update(|cx| {
        let english = Checker::new("SET UTF-8\n", "1\ncat\n").unwrap();
        Spelling::shared(cx).update(cx, |it, cx| it.insert("en", english, cx));
    });
    // Without the Dutch dictionary, the Dutch words are left alone.
    assert_eq!(mistakes(cx), ["dog"]);
    cx.update(|cx| {
        let dutch = Checker::new("SET UTF-8\n", "1\nkat\n").unwrap();
        Spelling::shared(cx).update(cx, |it, cx| it.insert("nl", dutch, cx));
    });
    assert_eq!(mistakes(cx), ["dog", "hond"]);
}

#[gpui_kit::test]
fn symbols_and_tables_go_into_the_text(cx: &mut TestAppContext) {
    let files = [
        (
            "main.tex",
            "\\documentclass{article}\n\\begin{document}\n\\input{part}\n\\end{document}",
        ),
        ("part.tex", ""),
    ];
    let fixture = Fixture::new(&files, cx);
    fixture.open("part.tex", cx);
    let symbol = |words: &str, cx: &mut TestAppContext| {
        fixture.press(key!("shift-y"), cx);
        fixture.type_text(words, cx);
        fixture.press("enter", cx);
    };
    symbol("fraction", cx);
    // In the formula that is there now, with the places to fill in.
    symbol("alpha", cx);
    fixture.press("tab", cx);
    fixture.type_text("2", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("part.tex"), "$\\frac{\\alpha}{2}$");
    assert_eq!(fixture.disk("main.tex"), files[0].1);
    fixture.press("end", cx);
    symbol("real numbers", cx);
    let main = fixture.disk("main.tex");
    assert!(
        main.contains("{article}\n\\usepackage{amssymb}\n"),
        "{main}"
    );
    // Tables come from the table creator, which has a test of its own.
    fixture.press(key!("shift-t"), cx);
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
}

#[gpui_kit::test]
fn pictures_are_pasted_into_the_project(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.typ", "")], cx);
    fixture.open("a.typ", cx);
    // The same picture again needs no second file.
    for size in [2, 2, 3] {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(size, size)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let picture = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.into_inner());
        let item = gpui_kit::ClipboardItem::new_image(&picture);
        cx.update(|cx| cx.write_to_clipboard(item));
        fixture.press(key!("v"), cx);
        fixture.finish_build(cx);
    }
    fixture.press(key!("s"), cx);
    let text = fixture.disk("a.typ");
    assert_eq!(
        text,
        "#image(\"picture.png\")".repeat(2) + "#image(\"picture-2.png\")"
    );
    assert!(fixture.folder.path().join("picture-2.png").exists());
}

/// All symbols as a document.
fn all_symbols(language: &str) -> String {
    use ream_language::{Snippet, formulas};
    let lines = formulas::symbols().into_iter().map(|it| {
        let filled = (1..5).fold(it.code(language).to_string(), |code, number| {
            code.replace(&format!("${number}"), "x")
        });
        format!("${}$\n\n", Snippet::parse(&filled).text)
    });
    let table = formulas::table(3, 2, language);
    let equation = formulas::equation(language).replace("$1", "x");
    let blocks = [table, equation].map(|it| Snippet::parse(&it).text + "\n\n");
    lines.chain(blocks).collect()
}

#[test]
fn typst_knows_all_symbols() {
    let folder = tempfile::tempdir().unwrap();
    let main = folder.path().join("a.typ");
    fs::write(&main, all_symbols("typst")).unwrap();
    let mut compiler = ream_typeset::typst::Compiler::new(folder.path(), &main).unwrap();
    let output = compiler.compile(&[]);
    assert!(output.problems.is_empty(), "{:?}", output.problems);
}

#[test]
#[ignore = "needs pdflatex"]
fn latex_knows_all_symbols() {
    let folder = tempfile::tempdir().unwrap();
    let text = all_symbols("latex");
    let text = format!(
        "\\documentclass{{article}}\\usepackage{{amsmath,amssymb}}\\begin{{document}}{text}\\end{{document}}"
    );
    fs::write(folder.path().join("a.tex"), text).unwrap();
    let output = std::process::Command::new("pdflatex")
        .args(["-halt-on-error", "-interaction=nonstopmode", "a.tex"])
        .current_dir(folder.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[gpui_kit::test]
fn grammar_is_checked_in_english(cx: &mut TestAppContext) {
    let files = [
        ("main.typ", "#set text(lang: \"en\")\nThis is an test.\n"),
        ("other.typ", "#set text(lang: \"nl\")\nThis is an test.\n"),
    ];
    let fixture = Fixture::new(&files, cx);
    let mistakes = |cx: &mut TestAppContext| {
        fixture.finish_build(cx);
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            document.editor.read(cx).mistakes(cx)
        })
    };
    fixture.open("other.typ", cx);
    assert!(mistakes(cx).is_empty());
    fixture.open("main.typ", cx);
    assert_eq!(mistakes(cx), ["an"]);
    cx.update(|cx| Spelling::shared(cx).update(cx, |it, cx| it.accept("This is an test.", cx)));
    assert!(mistakes(cx).is_empty());
}

#[gpui_kit::test]
fn projects_start_from_templates(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let folder = fixture.folder.path().join("my thesis");
    let template = crate::templates::TEMPLATES
        .iter()
        .find(|it| it.title == "Thesis in Typst");
    let start = new_project::Start::Own(template.unwrap());
    let create = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, window, cx| {
            this.create_project(start.clone(), folder.clone(), window, cx);
        });
        fixture.finish_build(cx);
        fixture.update(cx, |this, _, _| this.status.to_string())
    };
    assert!(create(cx).starts_with("Created"));
    let folder = folder.canonicalize().unwrap();
    let main = folder.join("main.typ");
    let chapter = folder.join("chapters/method.typ");
    fixture.update(cx, |this, window, cx| {
        assert_eq!(this.folder, Some(folder.clone()));
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(document.path(), Some(main.as_path()));
        this.open_path(&chapter, window, cx);
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(this.main_file_of(document, cx), Some(main.clone()));
    });
    // The second one needs another name.
    assert!(create(cx).contains("is there already"));
}

#[gpui_kit::test]
fn git_shows_what_changed(cx: &mut TestAppContext) {
    // Git runs on threads of its own.
    cx.executor().allow_parking();
    let fixture = Fixture::new(&[("a.typ", "one")], cx);
    fixture.open("a.typ", cx);
    fixture.update(cx, |this, window, cx| this.toggle_git(window, cx));
    fixture.finish_build(cx);
    let says = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.git.as_ref().unwrap().read(cx).describe(cx)
        })
    };
    assert_eq!(says(cx), "nothing");
    fixture.type_text("more ", cx);
    fixture.update(cx, |this, window, cx| {
        let panel = this.git.clone().unwrap();
        window.defer(cx, move |window, cx| {
            panel.update(cx, |it, cx| it.start(window, cx))
        });
    });
    fixture.finish_build(cx);
    assert_eq!(says(cx), "a.typ");
    // What Git sees is what the editor shows.
    assert_eq!(fixture.disk("a.typ"), "more one");
    fs::write(fixture.folder.path().join("b.typ"), "new").unwrap();
    fixture.update(cx, |this, _, cx| this.scan_folder(cx));
    fixture.finish_build(cx);
    assert_eq!(says(cx), "a.typ b.typ");
    // What is not saved yet shows too.
    fixture.open("b.typ", cx);
    fixture.type_text("x", cx);
    assert_eq!(says(cx), "a.typ b.typ*");
}

#[gpui_kit::test]
fn themes_and_sizes_are_applied(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;
    let fixture = Fixture::new(&[("a.typ", "one")], cx);
    let usual = cx.update(|cx| cx.theme().mono_font_family.clone());
    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.appearance = Appearance::Dark;
            it.dark_theme = "Nord".into();
            // Not a light one.
            it.light_theme = "Nord".into();
            it.text_size = Some(21.);
            it.interface_size = Some(500.);
            it.font = "No Such Font".into();
        })
    });
    let apply = |cx: &mut TestAppContext| {
        fixture.update(cx, |_, window, cx| apply_appearance(window, cx));
    };
    apply(cx);
    cx.update(|cx| {
        let theme = cx.theme();
        assert_eq!(theme.theme_name(), "Nord");
        assert_eq!(theme.background, gpui_kit::rgb(0x002e_3440).into());
        assert_eq!(theme.highlight_theme.name, "Nord");
        assert_eq!(theme.mono_font_size, px(21.));
        assert_eq!(theme.font_size, px(28.));
        assert_eq!(theme.mono_font_family, usual);
    });
    cx.update(|cx| Settings::update(cx, |it| it.appearance = Appearance::Light));
    apply(cx);
    cx.update(|cx| assert_eq!(cx.theme().theme_name(), "Default Light"));
    cx.update(|cx| Settings::update(cx, |it| *it = Settings::default()));
    apply(cx);
    cx.update(|cx| assert_eq!(cx.theme().mono_font_size, px(13.)));
}

#[gpui_kit::test]
fn shortcuts_can_be_changed(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("note.txt", "text")], cx);
    fixture.open("note.txt", cx);
    let preferences = fixture.update(cx, |_, _, cx| {
        preferences::Preferences::for_test(cx.weak_entity(), cx)
    });
    let record = |name: &'static str, keys: &str, cx: &mut TestAppContext| {
        preferences.update(cx, |it, _| it.record(name));
        fixture.press(keys, cx);
        preferences.read_with(cx, |it, _| it.note().unwrap_or_default().to_string())
    };
    // Only writes.
    assert!(record("ream::Save", "j", cx).starts_with("Hold "));
    assert!(record("ream::Save", key!("c"), cx).ends_with("needed for writing."));
    assert_eq!(
        record("ream::Save", key!("b"), cx),
        "Bold now has no shortcut."
    );
    fixture.type_text("new ", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("note.txt"), "text");
    fixture.press(key!("b"), cx);
    assert_eq!(fixture.disk("note.txt"), "new text");
    cx.update(|cx| {
        assert!(crate::shortcuts::keys_of("editor::Bold", cx).is_empty());
        assert_eq!(crate::shortcuts::keys_of("ream::Save", cx).len(), 1);
        // It takes its own keys back.
        assert_eq!(crate::shortcuts::reset("editor::Bold", cx), ["ream::Save"]);
        assert!(crate::shortcuts::reset("ream::Save", cx).is_empty());
    });
    fixture.type_text("er", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("note.txt"), "new ertext");
}

#[gpui_kit::test]
fn all_commands_can_be_searched(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("note.txt", "text")], cx);
    fixture.open("note.txt", cx);
    fixture.press(key!("shift-p"), cx);
    fixture.type_text("edit duplicate line up", cx);
    fixture.press("enter", cx);
    fixture.press(key!("s"), cx);
    assert_eq!(fixture.disk("note.txt"), "text\ntext");
    // Nothing to show in a plain text.
    fixture.press(key!("shift-p"), cx);
    fixture.type_text("build now", cx);
    fixture.press("enter", cx);
    fixture.press("escape", cx);
    fixture.press(key!("shift-p"), cx);
    fixture.type_text("switch between", cx);
    fixture.press("enter", cx);
    cx.update(|cx| assert_ne!(cx.global::<Settings>().appearance, Appearance::System));
}

/// What a screen reader gets to know about the window.
fn nodes(fixture: &Fixture, cx: &mut TestAppContext) -> Vec<serde_json::Value> {
    let mut cx = gpui_kit::VisualTestContext::from_window(fixture.window, cx);
    cx.simulate_accessibility_activation();
    let json = cx.update(|window, cx| {
        window.render_frame(cx);
        window.debug_a11y_tree_json()
    });
    let json: serde_json::Value = serde_json::from_str(&json.unwrap()).unwrap();
    let nodes = json["nodes"].as_object().unwrap().values().cloned();
    nodes.collect()
}

/// Things without a name, or that can only be clicked.
fn unreachable(fixture: &Fixture, cx: &mut TestAppContext) -> Vec<String> {
    let mut found = Vec::new();
    for node in nodes(fixture, cx) {
        let aria = &node["aria"];
        let can = |action: &str| {
            let actions = aria["on_action"].as_array();
            actions.is_some_and(|it| it.iter().any(|it| it == action))
        };
        let role = aria["role"].as_str().unwrap();
        let is_named = ["label", "placeholder"]
            .iter()
            .any(|it| aria[it].as_str().is_some_and(|it| !it.is_empty()));
        // The focus is on what is around these.
        let is_part = ["TreeItem", "ListBoxOption", "MenuItem"].contains(&role);
        // These come from the library. Folding only shows with the mouse, and
        // a number gets its name from the box around it, where the arrow keys
        // do the same as the buttons.
        let id = node["element_id"].as_str().unwrap_or_default();
        let is_number = || {
            aria["value"]
                .as_str()
                .is_some_and(|it| it.parse::<f64>().is_ok())
        };
        let known = ["fold-icon", "increment", "decrement"];
        if known.iter().any(|it| id.contains(it)) || role == "TextInput" && is_number() {
            continue;
        }
        if (can("Click") || can("Focus") && role != "Tree") && !is_named
            || can("Click") && !can("Focus") && !is_part
        {
            found.push(format!("{role} {id} {} {aria}", node["source_location"]));
        }
    }
    found
}

#[gpui_kit::test]
fn everything_has_a_name_and_can_be_reached(cx: &mut TestAppContext) {
    let files = [("a.typ", "= One\n\ntext #nope"), ("b.csv", "a,b\n1,2\n")];
    let fixture = Fixture::new(&files, cx);
    let mut found = unreachable(&fixture, cx);
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    found.extend(unreachable(&fixture, cx));
    let labels: Vec<_> = nodes(&fixture, cx)
        .iter()
        .filter_map(|it| Some(it["aria"]["label"].as_str()?.to_string()))
        .collect();
    assert!(labels.iter().any(|it| it == "One"), "{labels:?}");
    assert!(
        labels
            .iter()
            .any(|it| it.starts_with("Error: unknown variable: nope, a.typ:3"))
    );
    let show: [fn(&mut Workspace, &mut Window, &mut Context<Workspace>); 10] = [
        Workspace::toggle_chat,
        Workspace::toggle_comments,
        Workspace::start_comment,
        Workspace::toggle_git,
        Workspace::pick_command,
        Workspace::open_preferences,
        Workspace::open_sharing,
        Workspace::pick_template,
        Workspace::ask_for_line,
        |_, window, cx| tools::open_dialog(window, cx),
    ];
    for show in show {
        fixture.update(cx, show);
        cx.run_until_parked();
        found.extend(unreachable(&fixture, cx));
        fixture.update(cx, |_, window, cx| WindowExt::close_all_dialogs(window, cx));
    }
    fixture.open("b.csv", cx);
    found.extend(unreachable(&fixture, cx));
    found.sort();
    found.dedup();
    assert!(found.is_empty(), "{found:#?}");
}

#[gpui_kit::test]
fn the_keyboard_goes_around_the_window(cx: &mut TestAppContext) {
    let files = [("a.typ", "= One\n"), ("b.typ", "= Two\n")];
    let fixture = Fixture::new(&files, cx);
    fixture.open("a.typ", cx);
    fixture.finish_build(cx);
    use super::Pane::{Files, Outline, Preview, Tabs, Text};
    // The menus are in the window except on macOS, where they are at the top of the screen.
    #[cfg(not(target_os = "macos"))]
    let wanted = vec![Preview, Tabs, super::Pane::Menus, Files, Outline, Text];
    #[cfg(target_os = "macos")]
    let wanted = vec![Preview, Tabs, Files, Outline, Text];
    let mut seen = Vec::new();
    for _ in 0..wanted.len() {
        fixture.press("f6", cx);
        seen.push(fixture.update(cx, |it, window, cx| it.panes.focused(window, cx).unwrap()));
    }
    assert_eq!(seen, wanted);
    fixture.press("shift-f6", cx);
    fixture.press("shift-f6", cx);
    // The list of files: down to the second one, and open it.
    fixture.press("down", cx);
    fixture.press("enter", cx);
    cx.run_until_parked();
    let title = fixture.update(cx, |it, _, cx| {
        it.active_document().unwrap().read(cx).title()
    });
    assert_eq!(title, "b.typ");
}

#[gpui_kit::test]
fn vim_saves_and_closes(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let fixture = Fixture::new(&[("a.typ", "one")], cx);
    cx.update(|cx| cx.global_mut::<Settings>().vim = true);
    fixture.open("a.typ", cx);
    let status = |cx: &mut TestAppContext| {
        fixture.update(cx, |it, _, cx| {
            let editor = it.active_document()?.read(cx).editor.clone();
            editor.read(cx).vim_status(cx)
        })
    };
    assert_eq!(status(cx).as_deref(), Some("NORMAL"));
    for key in ["x", "d"] {
        fixture.press(key, cx);
    }
    assert_eq!(status(cx).as_deref(), Some("NORMAL d"));
    for key in ["escape", ":", "w", "enter"] {
        fixture.press(key, cx);
    }
    assert_eq!(fixture.disk("a.typ"), "ne");
    for key in ["x", ":", "w", "q", "enter"] {
        fixture.press(key, cx);
    }
    assert_eq!(fixture.disk("a.typ"), "e");
    assert!(fixture.update(cx, |it, _, _| it.active_document().is_none()));
}

#[gpui_kit::test]
fn a_project_on_a_server_is_found_again(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    let theirs = tempfile::tempdir().unwrap();
    fs::write(theirs.path().join("main.txt"), "hello").unwrap();
    let server = SharedProject::share(theirs.path(), &[], None).unwrap();
    let place = tempfile::tempdir().unwrap();
    let session = fixture.update(cx, |this, window, cx| {
        let session = cx.new(|_| Session::offline_guest(place.path()));
        this.use_session(session.clone(), window, cx);
        session
    });
    let welcome = Message::Welcome {
        project: "Thesis".into(),
        id: server.id(),
        you: 3,
        main: None,
        role: Role::Editor,
        is_server: true,
    };
    deliver(&fixture, &session, welcome, cx);
    for message in server.text_messages().unwrap() {
        deliver(&fixture, &session, message, cx);
    }
    deliver(&fixture, &session, Message::Ready, cx);
    cx.run_until_parked();
    let folder = fixture.update(cx, |this, _, _| this.folder.clone().unwrap());
    cx.update(|cx| {
        let projects = &cx.global::<Settings>().server_projects;
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].folder, folder);
        assert_eq!(projects[0].invite, "invite");
        assert!(!session.read(cx).is_in_charge());
    });

    // Owners decide, but the server does it.
    let invites = Invites {
        to_edit: "a".into(),
        to_view: "b".into(),
    };
    deliver(&fixture, &session, Message::Invites(invites), cx);
    session.update(cx, |it, cx| {
        assert!(it.is_in_charge() && !it.is_host());
        it.sent();
        it.set_role(5, Role::Viewer, cx);
        it.remove(5, cx);
        let wishes = [Manage::Role(5, Role::Viewer), Manage::Remove(5)];
        assert_eq!(it.sent(), wishes.map(Message::Manage));
    });

    // It looks for a lost server again, but not for one that refuses.
    let end = |reason: &str, cx: &mut TestAppContext| {
        let event = Event::Ended(reason.into());
        fixture.update(cx, |_, window, cx| {
            session.update(cx, |it, cx| it.deliver(event, window, cx));
        });
        cx.run_until_parked();
    };
    end("The connection was lost", cx);
    fixture.update(cx, |this, _, cx| {
        assert!(this.sharing.session.is_none());
        assert!(this.render_returning(cx).is_some());
    });
    fixture.update(cx, |this, window, cx| {
        this.use_session(session.clone(), window, cx);
    });
    end(REFUSED, cx);
    fixture.update(cx, |this, _, cx| {
        assert!(this.render_returning(cx).is_none());
        assert_eq!(this.status, REFUSED);
    });
}

#[gpui_kit::test]
fn a_project_is_shared_through_a_folder(cx: &mut TestAppContext) {
    use ream_collab::vault::{FolderStore, Invitation, Vault, mailbox_in};
    cx.executor().allow_parking();
    let fixture = Fixture::new(&[("main.typ", "= One\n")], cx);
    fixture.open("main.typ", cx);
    let shared = tempfile::tempdir().unwrap();
    fixture.update(cx, |this, _, cx| {
        this.share_through(shared.path(), cx).unwrap()
    });
    cx.run_until_parked();
    let invite = fixture.update(cx, |this, _, cx| {
        assert!(this.saves_by_itself(cx));
        this.sharing
            .sealed
            .as_ref()
            .unwrap()
            .invite
            .clone()
            .unwrap()
    });

    // Someone else, with the invite and the same folder.
    let theirs = tempfile::tempdir().unwrap();
    let invitation = Invitation::parse(&invite).unwrap();
    let state = theirs.path().join("state");
    let files = theirs.path().join("files");
    let mut vault = Vault::join(invitation.project, &files, &state, invitation.key).unwrap();
    vault.discard = |path| fs::remove_file(path);
    let store = FolderStore::new(&mailbox_in(shared.path(), invitation.project));
    vault.sync(&store).unwrap();
    assert_eq!(
        fs::read_to_string(files.join("main.typ")).unwrap(),
        "= One\n"
    );
    fs::write(files.join("main.typ"), "= One\nFrom Bob\n").unwrap();
    fs::write(files.join("bob.typ"), "Bob's").unwrap();
    vault.sync(&store).unwrap();

    fixture.update(cx, |this, _, cx| this.sync_sealed(cx));
    cx.run_until_parked();
    assert_eq!(fixture.disk("bob.typ"), "Bob's");
    fixture.update(cx, |this, _, cx| {
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(document.text(cx), "= One\nFrom Bob\n");
        assert!(!document.is_dirty());
    });

    // What is typed here is saved and goes out.
    fixture.type_text("Ada: ", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    fixture.update(cx, |this, _, cx| this.sync_sealed(cx));
    cx.run_until_parked();
    vault.sync(&store).unwrap();
    assert!(
        fs::read_to_string(files.join("main.typ"))
            .unwrap()
            .contains("Ada: ")
    );

    // Comments from the other one appear here, and answers go back.
    use ream_collab::comments::{Comment, Comments, Note};
    let note = Note::new("Bob", "Which one?").unwrap();
    let comment = Comment::new("main.typ".into(), 2, "One", note);
    let id = comment.id;
    let mut bobs = Comments::default();
    bobs.merge(vec![comment]);
    bobs.save(&files).unwrap();
    vault.sync(&store).unwrap();
    fixture.update(cx, |this, _, cx| this.sync_sealed(cx));
    cx.run_until_parked();
    fixture.update(cx, |this, _, cx| {
        assert_eq!(
            this.comments.all.get(id).unwrap().notes[0].text,
            "Which one?"
        );
        let answer = Note::new("Ada", "This one").unwrap();
        let mut comment = this.comments.all.get(id).unwrap().clone();
        comment.notes.push(answer);
        this.take_comments(vec![comment], cx);
        this.sync_sealed(cx);
    });
    cx.run_until_parked();
    let synced = vault.sync(&store).unwrap();
    assert_eq!(synced.comments[0].notes.len(), 2);
}

#[gpui_kit::test]
fn a_sealed_project_on_a_server(cx: &mut TestAppContext) {
    use ream_collab::{
        Reach,
        node::NodeStore,
        vault::{Invitation, Store as _, Vault},
    };
    cx.executor().allow_parking();
    // A server on this computer.
    let data = tempfile::tempdir().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (ready, code) = std::sync::mpsc::channel();
    let path = data.path().to_path_buf();
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let ready = |code: &str| ready.send(code.to_string()).unwrap();
        let stopped = async { drop(stopped.await) };
        let run = ream_node::Server::run(&path, Reach::LocalNetwork, ready, stopped);
        runtime.block_on(run).unwrap();
    });
    let code = code.recv().unwrap();
    let mut settings = Settings::default();
    settings.server = code;
    let fixture = Fixture::with_settings(settings, &[("main.typ", "= Plans\n")], cx);
    fixture.update(cx, |this, _, cx| this.seal_on_server(cx).unwrap());
    let wait = |cx: &mut TestAppContext, what: &str, done: &dyn Fn(&Workspace) -> bool| {
        for _ in 0..500 {
            cx.run_until_parked();
            if fixture.update(cx, |this, _, _| done(this)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no {what}");
    };
    let is_idle = |this: &Workspace| this.sharing.sealed.as_ref().is_some_and(|it| it.is_idle());
    wait(cx, "sealed project", &is_idle);
    let invite = fixture.update(cx, |this, _, _| {
        this.sharing.sealed.as_ref().unwrap().invite.clone()
    });
    let invitation = Invitation::parse(invite.as_deref().unwrap()).unwrap();
    assert!(invitation.server.is_some());

    // Someone else, through the server.
    let theirs = tempfile::tempdir().unwrap();
    let files = theirs.path().join("files");
    let state = theirs.path().join("state");
    let key = invitation.key.clone();
    let mut vault = Vault::join(invitation.project, &files, &state, key.clone()).unwrap();
    let server_place = invitation.server.clone().unwrap();
    let store = NodeStore::new(
        &server_place,
        invitation.project,
        key.access(),
        Reach::LocalNetwork,
    )
    .unwrap();
    vault.sync(&store).unwrap();
    assert_eq!(
        fs::read_to_string(files.join("main.typ")).unwrap(),
        "= Plans\n"
    );
    fs::write(files.join("main.typ"), "= Plans\nMore\n").unwrap();
    vault.sync(&store).unwrap();
    fixture.update(cx, |this, _, cx| this.sync_sealed(cx));
    wait(cx, "change", &|_| fixture_disk_has(&fixture, "More"));

    // A new key shuts them out.
    fixture.update(cx, |this, _, cx| this.rotate_key(cx).unwrap());
    wait(cx, "new key", &|this| {
        is_idle(this) && this.sharing.sealed.as_ref().unwrap().invite != invite
    });
    assert!(store.changes().is_err());
    let new = fixture.update(cx, |this, _, _| {
        this.sharing.sealed.as_ref().unwrap().invite.clone()
    });
    let new = Invitation::parse(&new.unwrap()).unwrap();
    let store = NodeStore::new(
        &server_place,
        new.project,
        new.key.access(),
        Reach::LocalNetwork,
    )
    .unwrap();
    vault.add_key(new.key).unwrap();
    vault.sync(&store).unwrap();
    drop(stop);
    server.join().unwrap();
}

fn fixture_disk_has(fixture: &Fixture, text: &str) -> bool {
    fs::read_to_string(fixture.folder.path().join("main.typ")).is_ok_and(|it| it.contains(text))
}

#[gpui_kit::test]
fn versions_of_a_project(cx: &mut TestAppContext) {
    use super::history::HistoryPanel;
    let fixture = Fixture::new(&[("main.typ", "first")], cx);
    fixture.open("main.typ", cx);
    let panel = fixture.update(cx, |this, window, cx| {
        let workspace = cx.entity().downgrade();
        let folder = this.folder.clone().unwrap();
        cx.new(|cx| HistoryPanel::new(workspace, folder, window, cx))
    });
    // Like clicks in the dialog, outside of the workspace.
    let on_panel =
        |cx: &mut TestAppContext,
         act: &dyn Fn(&mut HistoryPanel, &mut Window, &mut Context<HistoryPanel>)| {
            cx.update_window(fixture.window, |_, window, cx| {
                panel.update(cx, |it, cx| act(it, window, cx));
            })
            .unwrap();
            cx.run_until_parked();
        };
    on_panel(cx, &|it, window, cx| {
        it.name
            .update(cx, |it, cx| it.set_value("Draft", window, cx));
        it.keep(window, cx);
        assert_eq!(it.versions.len(), 1);
        assert_eq!(it.versions[0].name, "Draft");
    });
    fixture.type_text("changed ", cx);
    fixture.update(cx, |this, window, cx| {
        this.open_history(window, cx);
        window.close_all_dialogs(cx);
    });
    assert_eq!(fixture.disk("main.typ"), "changed first");
    fs::write(fixture.folder.path().join("extra.typ"), "extra").unwrap();
    on_panel(cx, &|it, window, cx| {
        {
            let draft = it.versions[0].clone();
            it.compare(draft.clone(), cx);
            // The first click only asks.
            it.go_back(draft.clone(), window, cx);
            assert_eq!(it.versions.len(), 1);
            it.go_back(draft, window, cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(fixture.disk("main.typ"), "first");
    assert!(!fixture.folder.path().join("extra.typ").exists());
    fixture.update(cx, |this, _, cx| {
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(document.text(cx), "first");
    });
    let versions = ream_project::history::History::new(fixture.folder.path())
        .versions()
        .unwrap();
    assert_eq!(versions.len(), 2);
    assert!(versions[0].files.contains_key("extra.typ"));
}

#[gpui_kit::test]
fn a_newer_version_is_offered_until_skipped(cx: &mut TestAppContext) {
    use ream_toolchain::updates::Newer;
    let fixture = Fixture::new(&[("main.typ", "")], cx);
    fixture.update(cx, |this, _, cx| {
        assert!(this.render_update_offer(cx).is_none());
        this.newer = Some(Newer {
            version: "9.1.0".parse().unwrap(),
            page: "https://github.com/t1sk3/ream/releases/tag/v9.1.0".into(),
            assets: Vec::new(),
        });
        assert!(this.render_update_offer(cx).is_some());
        // Where Ream updates itself, and while it does.
        this.updates_itself = true;
        assert!(this.render_update_offer(cx).is_some());
        this.updating = Some(Updating::Failed("the release is not signed".into()));
        assert!(this.render_update_offer(cx).is_some());
        this.updating = None;
        this.skip_update(cx);
        assert!(this.render_update_offer(cx).is_none());
        assert_eq!(cx.global::<Settings>().skipped_version, "9.1.0");
    });
}

/// How long typing takes in a whole thesis in one file. Only when asked for:
///   python3 scripts/big-thesis.py target/big-thesis
///   cargo test --release -p ream typing_in_a_thesis -- --ignored --nocapture
#[gpui_kit::test]
#[ignore = "needs scripts/big-thesis.py and a release build"]
fn typing_in_a_thesis(cx: &mut TestAppContext) {
    use std::time::Instant;
    let big = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/big-thesis");
    for (name, ending) in [("typst", "typ"), ("latex", "tex")] {
        let mut text = String::new();
        for chapter in 1..=12 {
            let file = big.join(format!("{name}/chapters/chapter{chapter:02}.{ending}"));
            text.push_str(&fs::read_to_string(file).expect("run scripts/big-thesis.py first"));
        }
        let file = format!("thesis.{ending}");
        let fixture = Fixture::new(&[(&file, &text)], cx);
        cx.executor().allow_parking();
        let start = Instant::now();
        fixture.open(&file, cx);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        let opened = start.elapsed();
        let (mut keys, mut after) = (Vec::new(), Vec::new());
        for letter in "results".chars() {
            let start = Instant::now();
            cx.update_window(fixture.window, |_, window, cx| {
                window.input(&letter.to_string(), cx);
                window.render_frame(cx);
            })
            .unwrap();
            keys.push(start.elapsed());
            let start = Instant::now();
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            after.push(start.elapsed());
        }
        keys.sort();
        after.sort();
        println!(
            "{name}: {} KB, opened in {opened:.0?}; a key and its frame {:.1?} (slowest {:.1?}); then in the background {:.0?}",
            text.len() / 1024,
            keys[keys.len() / 2],
            keys.last().unwrap(),
            after[after.len() / 2],
        );
    }
}

#[gpui_kit::test]
fn changes_go_straight_to_those_who_have_it_open(cx: &mut TestAppContext) {
    use ream_collab::Reach;
    use ream_collab::vault::{
        FolderStore, Invitation, Vault, mailbox_in,
        nearby::{NearbyEvent, nearby},
    };
    cx.executor().allow_parking();
    let fixture = Fixture::new(&[("main.typ", "= One\n")], cx);
    fixture.open("main.typ", cx);
    let shared = tempfile::tempdir().unwrap();
    fixture.update(cx, |this, _, cx| {
        this.share_through(shared.path(), cx).unwrap();
    });
    cx.run_until_parked();
    let invite = fixture.update(cx, |this, _, cx| {
        this.set_nearby(true, cx);
        this.sharing
            .sealed
            .as_ref()
            .unwrap()
            .invite
            .clone()
            .unwrap()
    });
    cx.update(|cx| {
        let sealed = &cx.global::<Settings>().sealed;
        assert!(sealed.iter().all(|it| it.nearby), "remembered per project");
    });

    // Bo has a copy of the folder, which then stops syncing.
    let invitation = Invitation::parse(&invite).unwrap();
    let mailbox = mailbox_in(shared.path(), invitation.project);
    let theirs = tempfile::tempdir().unwrap();
    let (files, copy) = (theirs.path().join("files"), theirs.path().join("copy"));
    let mut vault = Vault::join(
        invitation.project,
        &files,
        &theirs.path().join("state"),
        invitation.key,
    )
    .unwrap();
    vault.discard = |path| fs::remove_file(path);
    /// Like a sync program: a file that is being written, which Windows
    /// does not let anyone copy, comes along the next time.
    fn copy_folder(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).into_iter().flatten().flatten() {
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_folder(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).ok();
            }
        }
    }
    copy_folder(&mailbox, &copy);
    vault.sync(&FolderStore::new(&copy)).unwrap();
    let (link, mut events) = nearby(
        &copy,
        vault.keys().clone(),
        vault.writer(),
        Reach::LocalNetwork,
    );
    // Only the notes travel from now on.
    let here = |at: &Path| at.join("here");
    let mut met = false;
    for _ in 0..3000 {
        cx.run_until_parked();
        for (from, to) in [(here(&mailbox), here(&copy)), (here(&copy), here(&mailbox))] {
            if from.is_dir() {
                copy_folder(&from, &to);
            }
        }
        while let Ok(event) = events.try_recv() {
            met |= matches!(event, NearbyEvent::People(1));
        }
        let people = fixture.update(cx, |this, _, _| {
            this.sharing.sealed.as_ref().unwrap().people
        });
        if met && people == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(met, "they did not find each other");

    fs::write(files.join("main.typ"), "= One\nFrom Bo\n").unwrap();
    let synced = vault.sync(&FolderStore::new(&copy)).unwrap();
    let (name, change) = synced.sent_change.unwrap();
    link.pass(name, change);
    for _ in 0..1000 {
        cx.run_until_parked();
        if fixture.disk("main.typ") == "= One\nFrom Bo\n" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    fixture.update(cx, |this, _, cx| {
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(document.text(cx), "= One\nFrom Bo\n");
    });
    // Nothing of it went into the shared folder by another way.
    assert!(!fs::read_dir(mailbox.join("changes")).unwrap().any(|it| {
        let name = it.unwrap().file_name().to_string_lossy().into_owned();
        name.starts_with(&format!("{:016x}", vault.writer()))
    }));

    // Carets and remarks go the same way.
    let talker = link.talker();
    talker.caret("Bo".into(), Some(("main.typ".into(), 2, 5)));
    talker.say("Bo".into(), "Hello there".into());
    let (mut ours, mut theirs) = (None, None);
    for _ in 0..1000 {
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        theirs = fixture.update(cx, |this, _, cx| {
            let talk = this.sharing.sealed.as_ref()?.talk.clone()?;
            let talk = talk.read(cx);
            let editor = this.active_document()?.read(cx).editor.clone();
            let peers = editor
                .read(cx)
                .peers()
                .iter()
                .map(|it| (it.name.to_string(), it.anchor, it.head));
            Some((peers.collect::<Vec<_>>(), talk.count))
        });
        while let Ok(event) = events.try_recv() {
            if let NearbyEvent::Caret { place, .. } = event {
                ours = place;
            }
        }
        if ours.is_some()
            && theirs
                .as_ref()
                .is_some_and(|it| it.1 == 1 && !it.0.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(theirs, Some((vec![("Bo".to_string(), 2, 5)], 1)));
    assert_eq!(ours.map(|it| it.0), Some("main.typ".to_string()));
    fixture.update(cx, |this, _, cx| this.set_nearby(false, cx));
}

#[gpui_kit::test]
fn new_documents_can_start_in_latex(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, _, _| this.folder = None);
    let newest = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            let preview = this.active_preview(cx).map(|it| it.read(cx).is_live());
            (document.place(), document.text(cx), preview)
        })
    };
    // Typst, as before, unless the settings say otherwise.
    fixture.update(cx, |this, window, cx| this.new_document(window, cx));
    let (place, text, _) = newest(cx);
    assert_eq!(place.extension().unwrap(), "typ");
    assert!(text.contains("\n= Welcome"), "{text}");

    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.new_documents = NewDocuments::Latex;
            it.name = "Ada".into();
        })
    });
    fixture.update(cx, |this, window, cx| this.new_document(window, cx));
    let (place, text, live) = newest(cx);
    assert_eq!(place.extension().unwrap(), "tex");
    assert!(text.starts_with("\\documentclass[a4paper]{article}"));
    assert!(text.contains("\\author{Ada}"));
    // It cannot be saved first, so it builds while typing.
    assert_eq!(live, Some(true));
    // Typed text lands below the heading.
    fixture.type_text("Hello", cx);
    let (_, text, _) = newest(cx);
    assert!(text.contains("\\section{Introduction}\nHello\n"), "{text}");

    // And the other one on request.
    fixture.update(cx, |this, window, cx| {
        this.new_document_in(NewDocuments::Typst, window, cx)
    });
    assert_eq!(newest(cx).0.extension().unwrap(), "typ");
}

#[gpui_kit::test]
fn changes_by_other_programs_are_built(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        &[("main.typ", "#include \"part.typ\""), ("part.typ", "fine")],
        cx,
    );
    fixture.open("main.typ", cx);
    fixture.finish_build(cx);
    let problems = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| {
            let preview = this.active_preview(cx).unwrap();
            preview.read(cx).problems.len()
        })
    };
    assert_eq!(problems(cx), 0);
    let folder = fixture.folder.path().canonicalize().unwrap();

    // A file that is not open.
    fs::write(folder.join("part.typ"), "#wrong").unwrap();
    let changes = watch::Changes {
        paths: vec![folder.join("part.typ")],
        came_or_went: false,
        ..watch::Changes::default()
    };
    fixture.update(cx, |this, window, cx| {
        this.take_outside_changes(changes, window, cx)
    });
    fixture.finish_build(cx);
    assert_eq!(problems(cx), 1);

    // The open file, which shows the new text.
    fs::write(folder.join("main.typ"), "Just text").unwrap();
    let changes = watch::Changes {
        paths: vec![folder.join("main.typ")],
        came_or_went: false,
        ..watch::Changes::default()
    };
    fixture.update(cx, |this, window, cx| {
        this.take_outside_changes(changes, window, cx)
    });
    fixture.finish_build(cx);
    fixture.update(cx, |this, _, cx| {
        assert_eq!(
            this.tabs.documents[0].document.read(cx).text(cx),
            "Just text"
        );
    });
    assert_eq!(problems(cx), 0);
}

/// Programs such as Stata and Excel save by writing a new file and putting
/// it in the place of the old one. A part that is included, a CSV file that
/// is read and a PDF graph are all built again, also when none is open.
#[gpui_kit::test]
fn files_that_other_programs_replace_are_built(cx: &mut TestAppContext) {
    use notify::event::{CreateKind, EventKind, ModifyKind, RenameMode};

    let graph = |words: &str| {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("graph.typ");
        fs::write(
            &main,
            format!("#set page(width: 4cm, height: 3cm)\n{words}"),
        )
        .unwrap();
        let output = ream_typeset::typst::Compiler::new(folder.path(), &main)
            .unwrap()
            .compile(&[]);
        output.pdf.unwrap()
    };
    let main = "#include \"tables/results.typ\"\n\
                #table(columns: 2, ..csv(\"data.csv\").flatten())\n\
                #image(\"figures/plot.pdf\", width: 3cm)\n";
    let fixture = Fixture::new(
        &[
            ("main.typ", main),
            ("tables/results.typ", "Part one"),
            ("data.csv", "Name,Value\nfirst,1\n"),
        ],
        cx,
    );
    let folder = fixture.folder.path().canonicalize().unwrap();
    fs::create_dir(folder.join("figures")).unwrap();
    fs::write(folder.join("figures/plot.pdf"), graph("one")).unwrap();
    fixture.open("main.typ", cx);
    fixture.finish_build(cx);
    let shown = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| {
            let preview = this.active_preview(cx).unwrap();
            let preview = preview.read(cx);
            let text = (preview.pdf.clone())
                .and_then(|it| ream_typeset::pdf::Document::open(it).ok())
                .and_then(|it| it.text(0))
                .unwrap_or_default();
            (text, preview.problems.len())
        })
    };
    let (text, problems) = shown(cx);
    assert!(
        text.contains("Part one") && text.contains("first"),
        "{text}"
    );
    assert_eq!(problems, 0);

    // Written beside it, then renamed over it, as the watcher reports it.
    let replace = |name: &str, bytes: &[u8], cx: &mut TestAppContext| {
        let target = folder.join(name);
        let temporary = target.with_extension("tmp");
        fs::write(&temporary, bytes).unwrap();
        fs::rename(&temporary, &target).unwrap();
        let mut changes = watch::Changes::default();
        let created =
            notify::Event::new(EventKind::Create(CreateKind::File)).add_path(temporary.clone());
        let renamed = notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(temporary)
            .add_path(target);
        changes.add(&created, &folder);
        changes.add(&renamed, &folder);
        fixture.update(cx, |this, window, cx| {
            this.take_outside_changes(changes, window, cx)
        });
        fixture.finish_build(cx);
    };

    replace("tables/results.typ", b"Part two", cx);
    assert!(shown(cx).0.contains("Part two"));
    replace("data.csv", b"Name,Value\nsecond,2\n", cx);
    assert!(shown(cx).0.contains("second"));
    // A broken graph shows that the build read it; a good one again, too.
    replace("figures/plot.pdf", b"not a PDF", cx);
    assert_eq!(shown(cx).1, 1);
    replace("figures/plot.pdf", &graph("two"), cx);
    assert_eq!(shown(cx).1, 0);
}

#[gpui_kit::test]
fn programs_are_allowed_by_the_settings_for_own_projects(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("main.tex", "\\documentclass{article}")], cx);
    let trust = |cx: &mut TestAppContext| fixture.update(cx, |this, _, cx| this.trust(None, cx));
    assert_eq!(
        trust(cx),
        Trust {
            lualatex: true,
            reads_home: true,
            ..Trust::default()
        }
    );
    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.own_latexmkrc = true;
            // Not for the user's own projects.
            it.shared_shell_escape = true;
        })
    });
    assert_eq!(
        trust(cx),
        Trust {
            shell_escape: false,
            latexmkrc: true,
            // LuaLaTeX goes on working in the user's own projects.
            lualatex: true,
            reads_home: true,
        }
    );
    // Settings inside the project change nothing.
    let write = |name: &str, text: &str| fs::write(fixture.folder.path().join(name), text).unwrap();
    write(
        "settings.json",
        "{\"own_shell_escape\": true, \"shared_lualatex\": true}",
    );
    write(
        "ream.toml",
        "own_shell_escape = true\nshared_lualatex = true\n",
    );
    cx.run_until_parked();
    assert!(!trust(cx).shell_escape);
    cx.update(|cx| Settings::update(cx, |it| it.no_own_lualatex = true));
    assert!(!trust(cx).lualatex);
}

#[gpui_kit::test]
fn projects_from_others_stay_shared(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("main.tex", "\\documentclass{article}")], cx);
    let shared = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| (this.is_shared(cx), this.trust(None, cx)))
    };
    assert_eq!(
        shared(cx),
        (
            false,
            Trust {
                lualatex: true,
                reads_home: true,
                ..Trust::default()
            }
        )
    );

    // During a session, others can change it, also when the user allowed
    // LuaLaTeX for shared projects before: that is off again.
    cx.update(|cx| Settings::update(cx, |it| it.shared_lualatex = true));
    let session = fixture.update(cx, |this, window, cx| {
        let root = this.folder.clone().unwrap();
        let session = cx.new(|_| Session::offline(&root, &[]));
        this.use_session(session.clone(), window, cx);
        session
    });
    assert_eq!(shared(cx), (true, Trust::default()));

    // After the session, and without any connection, it is still theirs too.
    fixture.update(cx, |_, window, cx| {
        let event = Event::Ended("The session ended".into());
        session.update(cx, |it, cx| it.deliver(event, window, cx));
    });
    cx.run_until_parked();
    fixture.update(cx, |this, _, _| assert!(this.sharing.session.is_none()));
    assert_eq!(shared(cx), (true, Trust::default()));

    // Opened again, it is shared, and what was allowed before is not.
    cx.update(|cx| Settings::update(cx, |it| it.shared_lualatex = true));
    let folder = fixture.folder.path().to_path_buf();
    fixture.update(cx, |this, window, cx| {
        this.show_folder(folder.clone(), window, cx)
    });
    assert_eq!(shared(cx), (true, Trust::default()));
    // Unless the user keeps it for this project.
    let kept = folder.canonicalize().unwrap();
    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.shared_lualatex = true;
            it.trusted_shared.insert(kept.clone());
            it.remember_kept(&kept);
        })
    });
    fixture.update(cx, |this, window, cx| {
        this.show_folder(folder.clone(), window, cx)
    });
    assert!(shared(cx).1.lualatex);
}

#[gpui_kit::test]
fn a_file_from_others_is_shared_without_its_folder(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("mine.tex", "\\documentclass{article}")], cx);
    let place = tempfile::tempdir().unwrap();
    let theirs = place.path().canonicalize().unwrap().join("theirs");
    fs::create_dir(&theirs).unwrap();
    let main = theirs.join("main.tex");
    fs::write(&main, "\\documentclass{article}").unwrap();
    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.from_others.insert(theirs.clone());
        })
    });
    let trust = |main: &Path, cx: &mut TestAppContext| {
        fixture.update(cx, |this, _, cx| this.trust(Some(main), cx))
    };
    // Built while the user's own folder is open, or with no folder at all.
    assert!(!trust(&main, cx).lualatex);
    assert!(trust(&fixture.folder.path().join("mine.tex"), cx).lualatex);
    fixture.update(cx, |this, _, _| this.folder = None);
    assert!(!trust(&main, cx).lualatex);
    // Or with a folder open that holds it.
    let above = place.path().to_path_buf();
    fixture.update(cx, |this, window, cx| this.show_folder(above, window, cx));
    assert!(!trust(&main, cx).lualatex);
}

#[gpui_kit::test]
fn copies_on_a_server_and_in_shared_folders_are_shared(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let fixture = Fixture::new(&[("main.tex", "\\documentclass{article}")], cx);
    let is_shared = |cx: &mut TestAppContext| fixture.update(cx, |this, _, cx| this.is_shared(cx));
    let folder = fixture.folder.path().canonicalize().unwrap();

    // A copy of a project on a server, while the server cannot be reached.
    cx.update(|cx| {
        Settings::update(cx, |it| {
            it.server_projects.push(crate::settings::ServerProject {
                invite: "invite".into(),
                folder: folder.clone(),
            })
        })
    });
    assert!(is_shared(cx));
    cx.update(|cx| Settings::update(cx, |it| it.server_projects.clear()));
    assert!(!is_shared(cx));

    // Through a folder, and after that was given up.
    let through = tempfile::tempdir().unwrap();
    fixture.update(cx, |this, _, cx| {
        this.share_through(through.path(), cx).unwrap()
    });
    cx.run_until_parked();
    assert!(is_shared(cx));
    fixture.update(cx, |this, _, cx| {
        this.sharing.sealed = None;
        Settings::update(cx, |it| it.sealed.clear());
    });
    assert!(is_shared(cx));

    // Going on to a folder of the user's own leaves all that behind.
    fixture.update(cx, |this, _, cx| {
        this.share_through(through.path(), cx).unwrap()
    });
    cx.run_until_parked();
    let own = tempfile::tempdir().unwrap();
    fixture.update(cx, |this, window, cx| {
        this.open_folder(own.path().to_path_buf(), window, cx)
    });
    cx.run_until_parked();
    assert!(!is_shared(cx));
}

#[gpui_kit::test]
fn equations_go_in_with_the_packages_they_need(cx: &mut TestAppContext) {
    use super::equation_creator::Place;

    let main = "\\documentclass{article}\n\\begin{document}\nText\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main)], cx);
    fixture.open("main.tex", cx);
    fixture.update(cx, |this, window, cx| {
        this.insert_equation_code("\\mathbb{R}^n", Place::Numbered, "eq:space", window, cx)
    });
    cx.run_until_parked();
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(
        text.contains("\\begin{equation}\n  \\mathbb{R}^n\n  \\label{eq:space}\n\\end{equation}"),
        "{text}"
    );
    // And amssymb goes into the preamble.
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("\\usepackage{amssymb}"), "{text}");
}

#[gpui_kit::test]
fn a_created_plot_reads_its_data_from_where_it_is(cx: &mut TestAppContext) {
    use ream_creators::plot::{Data, Plot, Series};

    let main = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main), ("speed.csv", "t,v\n0,1\n1,3\n")], cx);
    fixture.open("main.tex", cx);
    let data = fixture.folder.path().join("speed.csv");
    let mut plot = Plot {
        series: vec![Series {
            data: Data::File {
                path: data.to_string_lossy().into_owned(),
                x: 0,
                y: 1,
                error: None,
                header: true,
                delimiter: ',',
            },
            ..Series::formula("x", 0.0, 1.0)
        }],
        label: "fig:speed".into(),
        ..Plot::default()
    };
    fixture
        .update(cx, |this, window, cx| this.save_plot(&plot, window, cx))
        .unwrap();
    let created = fixture.disk("created/plots/speed.tex");
    // LaTeX reads from the main file's folder, the model from its own.
    assert!(created.contains("{speed.csv}"), "{created}");
    let opened = ream_creators::open(&created).unwrap();
    let Data::File { path, .. } = &opened.model::<Plot>().unwrap().series[0].data else {
        panic!("no file");
    };
    assert_eq!(path, "../../speed.csv");
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    let line = text.lines().next().unwrap();
    let here = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        this.editable_at(document, &text, line.len() / 2, cx)
    });
    assert!(
        matches!(here, Some(editable::Here::Created(CreatedKind::Plot, _))),
        "{here:?} {text}"
    );
    // pgfplots goes into the preamble by itself.
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(
        text.contains("\\usepackage{pgfplots} % added by Ream"),
        "{text}"
    );
    assert!(
        text.contains("\\pgfplotsset{compat=1.16} % added by Ream"),
        "{text}"
    );

    // It opens again in the plot creator, and is saved back.
    let file = fixture.folder.path().join("created/plots/speed.tex");
    fixture.update(cx, |this, window, cx| {
        this.edit_created(file.clone(), window, cx)
    });
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
    plot.title = "Again".into();
    let plot = super::plot_creator::with_paths_from(&plot, &file);
    fixture
        .update(cx, |this, window, cx| {
            this.save_created_again(&plot, &file, false, window, cx)
        })
        .unwrap();
    let opened = ream_creators::open(&fixture.disk("created/plots/speed.tex")).unwrap();
    assert_eq!(opened.model::<Plot>().unwrap().title, "Again");
}

#[gpui_kit::test]
fn a_created_diagram_goes_into_typst_and_opens_again(cx: &mut TestAppContext) {
    use ream_creators::diagram::{Diagram, Start};

    let fixture = Fixture::new(&[("main.typ", "= Title\n")], cx);
    fixture.open("main.typ", cx);
    let mut diagram = Start::Flowchart.diagram();
    diagram.caption = "How it goes".into();
    fixture
        .update(cx, |this, window, cx| {
            this.save_diagram(&diagram, window, cx)
        })
        .unwrap();

    let created = fixture.disk("created/diagrams/how-it-goes.typ");
    let opened = ream_creators::open(&created).unwrap();
    assert_eq!(opened.model::<Diagram>().unwrap(), diagram);
    assert!(created.contains("fletcher.diagram("), "{created}");
    // Fletcher comes in through the file that every created one imports.
    let packages = fixture.disk("created/packages.typ");
    assert!(packages.contains("@preview/fletcher:"), "{packages}");
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    let line = text.lines().next().unwrap();
    let here = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        this.editable_at(document, &text, line.len() / 2, cx)
    });
    assert!(
        matches!(here, Some(editable::Here::Created(CreatedKind::Diagram, _))),
        "{here:?} {text}"
    );

    // The include line opens it again, in the diagram creator.
    fixture.press("up", cx);
    fixture.update(cx, |this, window, cx| this.edit_here(window, cx));
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
    let file = fixture
        .folder
        .path()
        .join("created/diagrams/how-it-goes.typ");
    diagram.nodes[0].text = "Begin".into();
    fixture
        .update(cx, |this, window, cx| {
            this.save_created_again(&diagram, &file, false, window, cx)
        })
        .unwrap();
    let opened = ream_creators::open(&fixture.disk("created/diagrams/how-it-goes.typ")).unwrap();
    assert_eq!(opened.model::<Diagram>().unwrap().nodes[0].text, "Begin");
}

#[gpui_kit::test]
fn a_created_table_is_included_with_its_packages(cx: &mut TestAppContext) {
    use ream_creators::table::Table;

    let main = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main)], cx);
    fixture.open("main.tex", cx);
    let mut table = Table::new(2, 2);
    table.rows = vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]];
    table.label = "tab:results".into();
    fixture
        .update(cx, |this, window, cx| this.save_table(&table, window, cx))
        .unwrap();

    let created = fixture.disk("created/tables/results.tex");
    let opened = ream_creators::open(&created).unwrap();
    assert_eq!(opened.model::<Table>().unwrap(), table);
    let text = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        })
    };
    assert!(text(cx).starts_with("\\input{created/tables/results}\n\\documentclass"));

    // The packages go into the preamble by themselves.
    let after = text(cx);
    assert!(
        after.contains("\\usepackage{booktabs} % added by Ream\n"),
        "{after}"
    );
    assert!(after.contains("\\input{created/tables/results}"));

    // A second table of the same name gets a file of its own.
    fixture
        .update(cx, |this, window, cx| this.save_table(&table, window, cx))
        .unwrap();
    assert!(
        fixture
            .folder
            .path()
            .join("created/tables/results-2.tex")
            .exists()
    );

    // The include line opens it again, and saving writes it back there.
    fixture.press("up", cx);
    fixture.press("up", cx);
    fixture.update(cx, |this, window, cx| this.edit_here(window, cx));
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
    let file = fixture.folder.path().join("created/tables/results.tex");
    table.caption = "Again".into();
    fixture
        .update(cx, |this, window, cx| {
            this.save_table_again(&table, &file, false, window, cx)
        })
        .unwrap();
    let opened = ream_creators::open(&fixture.disk("created/tables/results.tex")).unwrap();
    assert_eq!(opened.model::<Table>().unwrap().caption, "Again");

    // Changes by hand are only replaced when asked again.
    let by_hand = fixture
        .disk("created/tables/results.tex")
        .replace("Again", "By hand");
    fs::write(&file, &by_hand).unwrap();
    let refused = fixture.update(cx, |this, window, cx| {
        this.save_table_again(&table, &file, false, window, cx)
    });
    assert!(refused.is_err());
    assert_eq!(fixture.disk("created/tables/results.tex"), by_hand);
    fixture
        .update(cx, |this, window, cx| {
            this.save_table_again(&table, &file, true, window, cx)
        })
        .unwrap();
    assert!(
        !fixture
            .disk("created/tables/results.tex")
            .contains("By hand")
    );
}

#[gpui_kit::test]
fn the_table_creator_keeps_every_part_of_a_table(cx: &mut TestAppContext) {
    use ream_creators::{
        Language,
        table::{Align, Fill, Lines, Span, Table},
    };

    let fixture = Fixture::new(&[("main.tex", "")], cx);
    let mut table = Table::new(3, 3);
    table.rows = vec![
        vec!["Name".into(), "Scores".into(), String::new()],
        vec!["A".into(), "1.5".into(), "2".into()],
        vec![String::new(), "10.25".into(), "3".into()],
    ];
    table.align = vec![Align::Left, Align::Decimal, Align::Decimal];
    table.widths = vec![Some(2.5)];
    table.spans = vec![Span {
        row: 0,
        column: 1,
        rows: 1,
        columns: 2,
    }];
    table.fills = vec![Fill {
        row: 1,
        column: 0,
        color: "#fff2b3".into(),
    }];
    table.lines = Lines::Grid;
    table.notes = "Made up.".into();
    table.long = true;
    table.caption = "Scores".into();
    let kept = fixture.update(cx, |_, window, cx| {
        let creator = cx
            .new(|cx| super::table_creator::TableCreator::new(&table, Language::Latex, window, cx));
        creator.read(cx).table(cx)
    });
    assert_eq!(kept, table);
}

#[gpui_kit::test]
fn linked_tables_follow_their_data(cx: &mut TestAppContext) {
    use ream_creators::table::Table;

    let main = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main), ("results.csv", "A,B\n1,2\n")], cx);
    fixture.open("main.tex", cx);
    let data = fixture.folder.path().join("results.csv");
    let mut table = Table::new(0, 0);
    table.rows = vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]];
    table.caption = "Results".into();
    table.source = data.to_string_lossy().into_owned();
    fixture
        .update(cx, |this, window, cx| this.save_table(&table, window, cx))
        .unwrap();
    let saved = ream_creators::open(&fixture.disk("created/tables/results.tex")).unwrap();
    assert_eq!(saved.model::<Table>().unwrap().source, "../../results.csv");

    // The data changes, and the table follows.
    fs::write(&data, "A,B\n1,2\n3,4\n").unwrap();
    fixture.update(cx, |this, _, cx| {
        this.follow_linked_tables(std::slice::from_ref(&data), cx)
    });
    let text = fixture.disk("created/tables/results.tex");
    assert!(text.contains("3 & 4"), "{text}");

    // Not over changes by hand.
    let by_hand = text.replace("3 & 4", "3 & 5");
    fs::write(
        fixture.folder.path().join("created/tables/results.tex"),
        &by_hand,
    )
    .unwrap();
    fs::write(&data, "A,B\n9,9\n").unwrap();
    let status = fixture.update(cx, |this, _, cx| {
        this.follow_linked_tables(std::slice::from_ref(&data), cx);
        this.status.to_string()
    });
    assert_eq!(fixture.disk("created/tables/results.tex"), by_hand);
    assert!(status.contains("results.tex"), "{status}");
}

/// A spreadsheet with a decimal comma separates its cells with semicolons;
/// Typst reads the file itself, so the table has to say so.
#[gpui_kit::test]
fn linked_tables_keep_the_separator_of_their_file(cx: &mut TestAppContext) {
    use ream_creators::{Language, table::Table};

    let fixture = Fixture::new(
        &[
            ("main.typ", ""),
            ("survey.csv", "Region;Share\nFlanders;0,52\n"),
        ],
        cx,
    );
    fixture.open("main.typ", cx);
    let data = fixture.folder.path().join("survey.csv");
    let mut table = Table::new(0, 0);
    table.source = data.to_string_lossy().into_owned();

    // Opened in the creator, the table learns it from the file.
    let opened = fixture.update(cx, |_, window, cx| {
        let creator = cx
            .new(|cx| super::table_creator::TableCreator::new(&table, Language::Typst, window, cx));
        creator.read(cx).table(cx)
    });
    assert_eq!(opened.delimiter, ";");
    assert_eq!(opened.rows[1], ["Flanders", "0,52"]);

    // Saved without it, as by an older Ream, it is written when the data
    // changes.
    table.rows = vec![vec!["Region".into(), "Share".into()]];
    fixture
        .update(cx, |this, window, cx| this.save_table(&table, window, cx))
        .unwrap();
    fs::write(&data, "Region;Share\nFlanders;0,52\nWallonia;0,48\n").unwrap();
    fixture.update(cx, |this, _, cx| {
        this.follow_linked_tables(std::slice::from_ref(&data), cx)
    });
    let text = fixture.disk("created/tables/table.typ");
    assert!(
        text.contains("csv(\"../../survey.csv\", delimiter: \";\")"),
        "{text}"
    );
}

#[gpui_kit::test]
fn packages_go_with_the_last_created_file_that_needs_them(cx: &mut TestAppContext) {
    use ream_creators::{Language, table::Table, write};

    let main = "\\documentclass{article}\n\\usepackage{booktabs} % added by Ream\n\
                \\usepackage{multirow} % added by Ream\n\\usepackage{amsmath}\n\
                \\begin{document}\n\\input{created/tables/a}\n\\input{created/tables/b}\n\\end{document}\n";
    let simple = write(&Table::new(1, 1), Language::Latex, "").unwrap().text;
    let fixture = Fixture::new(&[("main.tex", main)], cx);
    let tables = fixture.folder.path().join("created/tables");
    fs::create_dir_all(&tables).unwrap();
    fs::write(tables.join("a.tex"), &simple).unwrap();
    fs::write(tables.join("b.tex"), &simple).unwrap();
    // As the project spells it: on macOS and Windows not as the fixture.
    let main = fixture.update(cx, |this, _, _| {
        this.folder.clone().unwrap().join("main.tex")
    });

    // multirow is needed by none, booktabs by both.
    fixture.update(cx, |this, window, cx| {
        this.offer_unneeded_anywhere(window, cx)
    });
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
    let new = fixture.update(cx, |this, _, cx| {
        this.without_unneeded(&main, cx).unwrap().1
    });
    assert!(new.contains("booktabs") && !new.contains("multirow") && new.contains("amsmath"));

    // Without the tables, booktabs goes too; amsmath was not Ream's.
    fs::remove_dir_all(&tables).unwrap();
    let new = fixture.update(cx, |this, _, cx| {
        this.without_unneeded(&main, cx).unwrap().1
    });
    assert!(
        !new.contains("booktabs") && new.contains("amsmath"),
        "{new}"
    );
}

#[gpui_kit::test]
fn the_diagram_creator_works_with_keys(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use ream_creators::{Language, diagram::Start};

    let fixture = Fixture::new(&[("main.typ", "= Notes\n")], cx);
    fixture.open("main.typ", cx);
    let creator = fixture.update(cx, |this, window, cx| {
        this.open_diagram_creator(
            &Start::Flowchart.diagram(),
            Language::Typst,
            None,
            window,
            cx,
        )
    });
    let key = |keys: &str, cx: &mut TestAppContext| {
        fixture.press(keys, cx);
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    key("", cx);
    fixture.update(cx, |_, window, cx| {
        let focus = creator.read(cx).canvas_focus();
        window.focus(&focus, cx);
    });
    let diagram = |cx: &mut TestAppContext| creator.read_with(cx, |it, cx| it.diagram(cx));
    let selected = |cx: &mut TestAppContext| creator.read_with(cx, |it, _| it.selected_name());
    let first = diagram(cx);
    let shapes = first.nodes.len();

    key("tab", cx);
    let id = first.nodes[0].id;
    assert_eq!(selected(cx), format!("node {id}"));
    key("right", cx);
    key("down", cx);
    let moved = diagram(cx).node(id).cloned().unwrap();
    assert_eq!(
        (moved.x, moved.y),
        (first.nodes[0].x + 0.5, first.nodes[0].y + 0.5)
    );
    key("secondary-d", cx);
    assert_eq!(diagram(cx).nodes.len(), shapes + 1);
    key("delete", cx);
    assert_eq!(diagram(cx).nodes.len(), shapes);
    assert_eq!(selected(cx), "nothing");

    // Each step comes back, and goes again.
    key("secondary-z", cx);
    assert_eq!(diagram(cx).nodes.len(), shapes + 1);
    key("secondary-z", cx);
    key("secondary-z", cx);
    key("secondary-z", cx);
    assert_eq!(diagram(cx), first);
    key("secondary-shift-z", cx);
    assert_eq!(diagram(cx).node(id).unwrap().x, first.nodes[0].x + 0.5);

    // Enter edits the text, which is undone at once, and Escape comes back.
    key("tab", cx);
    key("enter", cx);
    fixture.type_text("A", cx);
    fixture.type_text("B", cx);
    let text = diagram(cx).nodes[0].text.clone();
    assert!(text.ends_with("AB"), "{text}");
    key("escape", cx);
    let is_open = |cx: &mut TestAppContext| {
        cx.update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    };
    assert!(is_open(cx), "Escape in the text goes back to the canvas");
    key("secondary-z", cx);
    assert_eq!(diagram(cx).nodes[0].text, first.nodes[0].text);

    // The plane is endless: a shape goes further left than any, and the
    // others keep their places beside it.
    let before = diagram(cx);
    let lowest = before
        .nodes
        .iter()
        .map(|it| it.x)
        .fold(f32::INFINITY, f32::min);
    let steps = ((before.nodes[0].x - lowest) / 0.5) as usize + 2;
    for _ in 0..steps {
        key("left", cx);
    }
    let after = diagram(cx);
    assert_eq!(after.nodes[0].x, 0.0);
    for (old, new) in before.nodes.iter().zip(&after.nodes).skip(1) {
        assert_eq!(new.x - old.x, 1.0, "the others move by the same");
    }
    key("secondary-z", cx);

    // Escape lets go first, and then closes as usual.
    key("escape", cx);
    assert_eq!(selected(cx), "nothing");
    assert!(is_open(cx));
    key("escape", cx);
    assert!(!is_open(cx));
}

#[gpui_kit::test]
fn the_table_creator_goes_through_cells_like_a_spreadsheet(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use ream_creators::{Language, table::Table};

    let fixture = Fixture::new(&[("main.typ", "= Notes\n")], cx);
    fixture.open("main.typ", cx);
    let creator = fixture.update(cx, |this, window, cx| {
        this.open_table_creator(&Table::new(2, 2), Language::Typst, None, window, cx)
    });
    let key = |keys: &str, cx: &mut TestAppContext| {
        fixture.press(keys, cx);
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    key("", cx);
    fixture.update(cx, |_, window, cx| {
        creator.update(cx, |it, cx| it.put_caret(0, 0, window, cx))
    });
    key("", cx);
    let state = |cx: &mut TestAppContext| creator.read_with(cx, |it, _| it.caret_and_size());

    key("enter", cx);
    assert_eq!(state(cx), (Some((1, 0)), (2, 2)));
    // Below the last row, a new one comes, and Enter does not insert.
    key("enter", cx);
    assert_eq!(state(cx), (Some((2, 0)), (3, 2)));
    key("tab", cx);
    assert_eq!(state(cx), (Some((2, 1)), (3, 2)));
    key("tab", cx);
    assert_eq!(state(cx), (Some((3, 0)), (4, 2)));
    key("up", cx);
    key("shift-tab", cx);
    assert_eq!(state(cx), (Some((1, 1)), (4, 2)));
    key("shift-enter", cx);
    assert_eq!(state(cx), (Some((0, 1)), (4, 2)));
    let is_open = |cx: &mut TestAppContext| {
        cx.update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    };
    assert!(is_open(cx));
    fixture.type_text("Name", cx);

    // Ctrl+Enter, from inside a cell, inserts.
    key("secondary-enter", cx);
    assert!(!is_open(cx));
    let made = fs::read_dir(fixture.folder.path().join("created/tables"))
        .unwrap()
        .count();
    assert_eq!(made, 1);
}

#[gpui_kit::test]
fn what_a_creator_made_opens_again_wherever_it_is(cx: &mut TestAppContext) {
    let table = ream_creators::table::Table::new(1, 1);
    let made = ream_creators::write(&table, ream_creators::Language::Latex, "").unwrap();
    let made = made.text.as_str();
    let main = "\\documentclass{article}\n\\begin{document}\n\\input{tables/moved}\n\\input{plain}\nSee $a^2 + b$ here.\n\\end{document}\n";
    let fixture = Fixture::new(
        &[
            ("main.tex", main),
            ("tables/moved.tex", made),
            ("plain.tex", "Just text.\n"),
        ],
        cx,
    );
    fixture.open("main.tex", cx);
    let at = |needle: &str, cx: &mut TestAppContext| {
        let offset = main.find(needle).unwrap() + 1;
        fixture.workspace.read_with(cx, |this, cx| {
            let document = this.active_document().unwrap().read(cx);
            this.editable_at(document, main, offset, cx)
        })
    };
    // Out of its folder, the file still says what made it.
    let moved = at("\\input{tables", cx);
    assert!(
        matches!(&moved, Some(editable::Here::Created(CreatedKind::Table, file)) if file.ends_with("tables/moved.tex")),
        "{moved:?}"
    );
    assert_eq!(at("\\input{plain", cx), None);
    assert_eq!(at("See", cx), None);
    let formula = main.find("$a").unwrap();
    assert_eq!(
        at("a^2", cx),
        Some(editable::Here::Equation(
            formula..formula + "$a^2 + b$".len()
        ))
    );

    // The menu of the editor asks the workspace.
    let label = fixture.workspace.read_with(cx, |this, cx| {
        let editor = this.active_document().unwrap().read(cx).editor.clone();
        let editable = editor.read(cx).editable.clone().unwrap();
        editable(main, main.find("a^2").unwrap(), cx)
    });
    assert_eq!(label.as_deref(), Some("Edit equation…"));

    // The equation opens with what it says, and inserting replaces it.
    fixture.update(cx, |this, window, cx| {
        let editor = this.active_document().unwrap().read(cx).editor.clone();
        editor.update(cx, |it, cx| {
            it.select_bytes(formula + 2..formula + 2, cx);
        });
        this.edit_here(window, cx);
    });
    let key = |keys: &str, cx: &mut TestAppContext| {
        fixture.press(keys, cx);
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    key("", cx);
    let is_open = cx
        .update_window(fixture.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(is_open);
    key("", cx);
    fixture.type_text(" + c", cx);
    key("secondary-enter", cx);
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("See $a^2 + b + c$ here."), "{text}");
}

#[gpui_kit::test]
fn a_new_document_takes_a_table_before_it_is_saved(cx: &mut TestAppContext) {
    use ream_creators::table::Table;

    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, window, cx| {
        this.new_document_in(NewDocuments::Latex, window, cx)
    });
    fixture.type_text("\\documentclass{article}\n\\begin{document}\n", cx);
    let mut table = Table::new(2, 2);
    table.rows = vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]];
    table.label = "tab:first".into();
    fixture
        .update(cx, |this, window, cx| this.save_table(&table, window, cx))
        .unwrap();
    cx.run_until_parked();
    let text = |cx: &mut TestAppContext| {
        fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        })
    };
    // The code itself, to show at once, with its packages.
    let inline = text(cx);
    assert!(inline.contains("\\toprule"), "{inline}");
    assert!(
        inline.contains("\\usepackage{booktabs} % added by Ream"),
        "{inline}"
    );
    assert_eq!(ream_creators::inline_blocks(&inline).len(), 1);
    assert!(!fixture.folder.path().join("created").exists());

    // It opens again from there.
    let caret = inline.find("\\toprule").unwrap();
    let here = fixture.workspace.read_with(cx, |this, cx| {
        let document = this.active_document().unwrap().read(cx);
        this.editable_at(document, &inline, caret, cx)
    });
    assert!(
        matches!(here, Some(editable::Here::Inline(CreatedKind::Table, _))),
        "{here:?}"
    );

    // Saving moves it to a file of its own.
    let target = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("paper.tex");
    fixture.update(cx, |this, window, cx| {
        let document = this.active_document().unwrap().clone();
        this.save(document, window, cx).detach();
    });
    cx.simulate_new_path_selection(|_| Some(target));
    cx.run_until_parked();
    let saved = fixture.disk("paper.tex");
    assert!(saved.contains("\\input{created/tables/first}\n"), "{saved}");
    assert!(!saved.contains("\\toprule"), "{saved}");
    assert!(saved.contains("\\usepackage{booktabs}"), "{saved}");
    let created = fixture.disk("created/tables/first.tex");
    assert_eq!(
        ream_creators::open(&created)
            .unwrap()
            .model::<Table>()
            .unwrap(),
        table
    );
}

#[gpui_kit::test]
fn a_new_typst_document_takes_a_diagram_with_its_import(cx: &mut TestAppContext) {
    use ream_creators::diagram::Start;

    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, window, cx| {
        this.new_document_in(NewDocuments::Typst, window, cx)
    });
    fixture.type_text("= Notes\n", cx);
    let diagram = Start::Flowchart.diagram();
    fixture
        .update(cx, |this, window, cx| {
            this.save_diagram(&diagram, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let inline = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(inline.contains("#import \"@preview/fletcher:"), "{inline}");
    assert!(inline.contains("fletcher.diagram("), "{inline}");

    let target = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("notes.typ");
    fixture.update(cx, |this, window, cx| {
        let document = this.active_document().unwrap().clone();
        this.save(document, window, cx).detach();
    });
    cx.simulate_new_path_selection(|_| Some(target));
    cx.run_until_parked();
    let saved = fixture.disk("notes.typ");
    assert!(
        saved.contains("\n= Notes\n#include \"created/diagrams/"),
        "{saved}"
    );
    assert!(!saved.contains("fletcher"), "{saved}");
    let packages = fixture.disk("created/packages.typ");
    assert!(packages.contains("@preview/fletcher:"), "{packages}");
}

#[gpui_kit::test]
fn a_new_document_without_a_folder_saves_its_diagram_beside_it(cx: &mut TestAppContext) {
    use ream_creators::diagram::Start;

    let fixture = Fixture::new(&[], cx);
    fixture.update(cx, |this, _, _| this.folder = None);
    fixture.update(cx, |this, window, cx| this.new_document(window, cx));
    let diagram = Start::Flowchart.diagram();
    fixture
        .update(cx, |this, window, cx| {
            this.save_diagram(&diagram, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let folder = fixture.folder.path().canonicalize().unwrap().join("sub");
    fs::create_dir_all(&folder).unwrap();
    let target = folder.join("notes.typ");
    cx.simulate_keystrokes(fixture.window, "secondary-s");
    cx.simulate_new_path_selection(|_| Some(target.clone()));
    cx.run_until_parked();
    fixture.update(cx, |this, _, cx| {
        let document = this.active_document().unwrap().read(cx);
        assert_eq!(document.path(), Some(target.as_path()));
        assert!(!document.is_dirty());
        assert_eq!(this.status.as_ref(), "Saved");
        // Its folder opens as the project.
        assert_eq!(this.folder.as_deref(), Some(folder.as_path()));
    });
    let saved = fs::read_to_string(&target).unwrap();
    assert!(saved.contains("#include \"created/diagrams/"), "{saved}");
    assert!(!saved.contains("ream:"), "{saved}");
    assert!(folder.join("created/packages.typ").exists());
}

#[gpui_kit::test]
fn a_plot_keeps_the_look_of_its_series(cx: &mut TestAppContext) {
    use ream_creators::plot::{Kind, LineStyle, Look, Mark, Plot, Series};

    let fixture = Fixture::new(&[], cx);
    let look = Look {
        mark: Some(Mark::Triangle),
        mark_size: Some(7.5),
        line_width: Some(2.0),
        line_style: LineStyle::Dotted,
        smooth: true,
    };
    let plot = Plot {
        series: vec![Series {
            kind: Kind::Both,
            look: look.clone(),
            ..Series::formula("x^2", 0.0, 1.0)
        }],
        ..Plot::default()
    };
    let again = fixture.update(cx, |_, window, cx| {
        let creator = cx.new(|cx| {
            super::plot_creator::PlotCreator::new(&plot, ream_creators::Language::Typst, window, cx)
        });
        creator.read(cx).plot(cx)
    });
    assert_eq!(again.series[0].look, look);
}

#[gpui_kit::test]
fn a_figure_is_drawn_on_and_cropped_by_hand(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, VisualTestContext, point, px};
    use ream_creators::{
        Language,
        figure::{Figure, Mark},
    };

    let fixture = Fixture::new(&[("main.typ", "= Notes\n")], cx);
    let picture = fixture
        .folder
        .path()
        .canonicalize()
        .unwrap()
        .join("site.png");
    fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../creators/tests/fixtures/picture.png"
        ),
        &picture,
    )
    .unwrap();
    fixture.open("main.typ", cx);
    let creator = fixture.update(cx, |this, window, cx| {
        this.open_figure_creator(&Figure::default(), Language::Typst, None, window, cx)
    });
    let frame = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    frame(cx);
    fixture.update(cx, |_, window, cx| {
        creator.update(cx, |it, cx| {
            it.add_files(std::slice::from_ref(&picture), window, cx)
        });
    });
    frame(cx);
    // The picture is 60 by 40, so it fills the view's height, in its middle.
    let view = creator.read_with(cx, |it, _| it.view_bounds());
    assert!(view.size.width > px(100.), "{view:?}");
    let (width, height) = (300.0 * 1.5, 300.0);
    let left = (520.0 - width) / 2.0;
    let at = |x: f32, y: f32| {
        point(
            view.origin.x + px(left + x * width),
            view.origin.y + px(y * height),
        )
    };
    let mut mouse = VisualTestContext::from_window(fixture.window, cx);
    let none = Modifiers::none();
    let drag = |mouse: &mut VisualTestContext, from, to| {
        mouse.simulate_mouse_down(from, MouseButton::Left, none);
        mouse.simulate_mouse_move(to, MouseButton::Left, none);
        mouse.simulate_mouse_up(to, MouseButton::Left, none);
    };
    drag(&mut mouse, at(0.5, 0.5), at(0.75, 0.75));
    let figure = |cx: &mut TestAppContext| creator.read_with(cx, |it, cx| it.figure(cx));
    let marks = figure(cx).panels[0].marks.clone();
    let [Mark::Arrow { from, to, .. }] = marks.as_slice() else {
        panic!("{marks:?}");
    };
    assert!(
        (from[0] - 0.5).abs() < 0.01 && (to[1] - 0.75).abs() < 0.01,
        "{marks:?}"
    );

    // Keeping the right half moves the arrow along, to the same place on
    // the picture.
    creator.update(cx, |it, _| it.tool = super::figure_creator::Tool::Crop);
    drag(&mut mouse, at(0.5, 0.02), at(0.99, 0.98));
    let panel = figure(cx).panels[0].clone();
    assert!((panel.crop.left - 0.45).abs() < 0.01, "{:?}", panel.crop);
    let Mark::Arrow { from, .. } = &panel.marks[0] else {
        panic!()
    };
    assert!(from[0].abs() < 0.1, "{:?}", panel.marks);

    // The keys of the diagram work on the selected mark.
    creator.update(cx, |it, _| it.mark = Some(0));
    fixture.press("delete", cx);
    assert!(figure(cx).panels[0].marks.is_empty());
    fixture.press("secondary-z", cx);
    assert_eq!(figure(cx).panels[0].marks.len(), 1);

    // Inserted, it gets a file of its own, which opens again.
    fixture.press("secondary-enter", cx);
    frame(cx);
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(
        text.contains("#include \"created/figures/figure.typ\""),
        "{text}"
    );
    let file = fixture.folder.path().join("created/figures/figure.typ");
    let saved = fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains("ream-panel(\"../../site.png\", crop: (0.45"),
        "{saved}"
    );
    assert_eq!(editable::kind_of_created(&file), Some(CreatedKind::Figure));
}

#[gpui_kit::test]
fn a_new_source_is_added_once_and_cited(cx: &mut TestAppContext) {
    use ream_language::source::Id;

    let answer = include_str!("../../../language/tests/fixtures/doi.json");
    let source = Id::Doi("10.1038/nature14539".into()).read(answer).unwrap();
    let main = "= Notes\n\nAs shown \n\n#bibliography(\"sources.yml\")\n";
    let fixture = Fixture::new(&[("main.typ", main)], cx);
    fixture.open("main.typ", cx);
    let caret = main.find("shown ").unwrap() + "shown ".len();
    let ask = |cx: &mut TestAppContext| {
        fixture.update(cx, |this, window, cx| {
            let editor = this.active_document().unwrap().read(cx).editor.clone();
            editor.update(cx, |it, cx| it.select_bytes(caret..caret, cx));
            this.ask_for_new_source(window, cx).unwrap()
        })
    };
    let frame = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    let form = ask(cx);
    frame(cx);
    fixture.update(cx, |_, window, cx| {
        form.update(cx, |it, cx| it.fill(&source, window, cx));
    });
    assert_eq!(form.read_with(cx, |it, _| it.same.clone()), None);
    fixture.press("secondary-enter", cx);
    frame(cx);
    let yaml = fixture.disk("sources.yml");
    assert!(
        yaml.starts_with("lecun2015deep:\n  type: \"article\""),
        "{yaml}"
    );
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("As shown @lecun2015deep"), "{text}");

    // The second time, it is found, and only cited.
    let form = ask(cx);
    frame(cx);
    fixture.update(cx, |_, window, cx| {
        form.update(cx, |it, cx| it.fill(&source, window, cx));
    });
    assert_eq!(
        form.read_with(cx, |it, _| it.same.clone()),
        Some(("lecun2015deep".to_owned(), "sources.yml".to_owned()))
    );
    fixture.press("secondary-enter", cx);
    frame(cx);
    assert_eq!(fixture.disk("sources.yml"), yaml);

    // LaTeX gets BibTeX, in the file its document names.
    let main = "\\documentclass{article}\n\\begin{document}\nAs shown \n\\bibliography{refs}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main), ("refs.bib", "")], cx);
    fixture.open("main.tex", cx);
    let caret = main.find("shown ").unwrap() + "shown ".len();
    let form = fixture.update(cx, |this, window, cx| {
        let editor = this.active_document().unwrap().read(cx).editor.clone();
        editor.update(cx, |it, cx| it.select_bytes(caret..caret, cx));
        this.ask_for_new_source(window, cx).unwrap()
    });
    cx.run_until_parked();
    cx.update_window(fixture.window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    fixture.update(cx, |_, window, cx| {
        form.update(cx, |it, cx| it.fill(&source, window, cx));
    });
    fixture.press("secondary-enter", cx);
    cx.run_until_parked();
    let bib = fixture.disk("refs.bib");
    assert!(bib.starts_with("@article{lecun2015deep,"), "{bib}");
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("As shown \\cite{lecun2015deep}"), "{text}");
}

/// Typst reads only files inside the project, so data and pictures from
/// elsewhere are copied in when the creator saves.
#[gpui_kit::test]
fn files_from_outside_the_project_are_copied_into_it(cx: &mut TestAppContext) {
    use ream_creators::plot::{Data, Plot, Series};

    let fixture = Fixture::new(&[("main.typ", "= Results\n")], cx);
    fixture.open("main.typ", cx);
    let outside = tempfile::tempdir().unwrap();
    let data = outside.path().join("speed.csv");
    fs::write(&data, "t,v\n0,1\n1,3\n").unwrap();
    let series = |path: &Path| Series {
        data: Data::File {
            path: path.to_string_lossy().into_owned(),
            x: 0,
            y: 1,
            error: None,
            header: true,
            delimiter: ',',
        },
        ..Series::formula("x", 0.0, 1.0)
    };
    let plot = Plot {
        series: vec![series(&data), series(&data)],
        label: "speed".into(),
        ..Plot::default()
    };
    fixture
        .update(cx, |this, window, cx| this.save_plot(&plot, window, cx))
        .unwrap();
    assert_eq!(fixture.disk("data/speed.csv"), "t,v\n0,1\n1,3\n");
    assert!(!fixture.folder.path().join("data/speed-2.csv").exists());
    let created = fixture.disk("created/plots/speed.typ");
    let opened = ream_creators::open(&created).unwrap();
    let Data::File { path, .. } = &opened.model::<Plot>().unwrap().series[1].data else {
        panic!("no file");
    };
    assert_eq!(path, "../../data/speed.csv");
    cx.run_until_parked();
    let status = fixture
        .workspace
        .read_with(cx, |this, _| this.status.clone());
    assert!(status.contains("speed.csv"), "{status}");

    // A file inside stays where it is.
    let inside = fixture.folder.path().join("data/speed.csv");
    let plot = Plot {
        series: vec![series(&inside)],
        label: "again".into(),
        ..Plot::default()
    };
    fixture
        .update(cx, |this, window, cx| this.save_plot(&plot, window, cx))
        .unwrap();
    assert!(!fixture.folder.path().join("data/speed-2.csv").exists());
}

/// A table from a sheet of Excel or LibreOffice reads a CSV file that Ream
/// writes from it, and follows when the spreadsheet is saved again; in
/// LaTeX, where Ream writes the cells, and in Typst, which reads the file.
#[gpui_kit::test]
fn tables_from_spreadsheets_follow_them(cx: &mut TestAppContext) {
    use ream_creators::table::{FromSheet, Table};

    let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/how-to/examples/stata-and-excel/data");
    let changed = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-data");
    let main = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main), ("main.typ", "= Results\n")], cx);
    for (ending, document, table_file) in [
        ("xlsx", "main.tex", "created/tables/survey.tex"),
        ("ods", "main.typ", "created/tables/survey.typ"),
    ] {
        fixture.open(document, cx);
        let workbook = fixture.folder.path().join(format!("survey.{ending}"));
        fs::copy(examples.join(format!("survey.{ending}")), &workbook).unwrap();
        let mut table = Table::new(0, 0);
        table.caption = "Survey".into();
        table.label = "tab:survey".into();
        table.sheet = Some(FromSheet {
            workbook: workbook.to_string_lossy().into_owned(),
            sheet: "Results".into(),
            range: "A1:D3".into(),
            decimal_comma: true,
        });
        fixture
            .update(cx, |this, window, cx| this.save_table(&table, window, cx))
            .unwrap();
        let csv = format!(
            "data/survey-Results{}.csv",
            if ending == "ods" { "-2" } else { "" }
        );
        assert_eq!(
            fixture.disk(&csv),
            "Region;Mean;Count;Total\nLiège;0,62;120;74,4\nGent;0,585;80;46,8\n",
            "{ending}"
        );
        let text = fixture.disk(table_file);
        let saved = ream_creators::open(&text)
            .unwrap()
            .model::<Table>()
            .unwrap();
        let from = saved.sheet.unwrap();
        assert_eq!(from.workbook, format!("../../survey.{ending}"));
        assert_eq!(saved.source, format!("../../{csv}"));
        assert_eq!(saved.delimiter, ";");

        // Saved again in Excel or LibreOffice, with Gent's mean changed.
        fs::copy(changed.join(format!("survey-changed.{ending}")), &workbook).unwrap();
        fixture.update(cx, |this, _, cx| {
            this.follow_linked_tables(std::slice::from_ref(&workbook), cx)
        });
        assert!(fixture.disk(&csv).contains("Gent;0,7;80;56"), "{ending}");
        let text = fixture.disk(table_file);
        if ending == "xlsx" {
            assert!(text.contains("Gent & 0,7 & 80 & 56"), "{text}");
        } else {
            assert!(text.contains("delimiter: \";\""), "{text}");
        }
        // The spreadsheet itself is never written.
        assert_eq!(
            fs::read(&workbook).unwrap(),
            fs::read(changed.join(format!("survey-changed.{ending}"))).unwrap()
        );
    }
}

/// Code goes into a file of its own, the package goes into the preamble,
/// and the creator opens it again as it was.
#[gpui_kit::test]
fn listings_are_inserted_and_open_again(cx: &mut TestAppContext) {
    use ream_creators::listing::{Kind, Listing};

    let main = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("main.tex", main)], cx);
    fixture.open("main.tex", cx);
    let listing = Listing {
        kind: Kind::Algorithm,
        text: "for each $x$ in $A$ do\n  print $x$\n".into(),
        marked: "2".into(),
        caption: "Print all".into(),
        label: "alg:print".into(),
        ..Listing::default()
    };
    fixture
        .update(cx, |this, window, cx| {
            this.save_listing(&listing, window, cx)
        })
        .unwrap();
    let file = fixture.folder.path().join("created/listings/print.tex");
    let created = fs::read_to_string(&file).unwrap();
    assert!(created.contains("\\begin{algorithmic}[1]"), "{created}");
    assert_eq!(
        super::editable::kind_of_created(&file),
        Some(CreatedKind::Listing)
    );
    cx.run_until_parked();
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("\\input{created/listings/print}"), "{text}");
    assert!(text.contains("\\usepackage{algpseudocode}"), "{text}");

    let opened = ream_creators::open(&created)
        .unwrap()
        .model::<Listing>()
        .unwrap();
    assert_eq!(opened, listing);
    let again = fixture.update(cx, |_, window, cx| {
        let creator = cx.new(|cx| {
            super::listing_creator::ListingCreator::new(
                &opened,
                ream_creators::Language::Latex,
                window,
                cx,
            )
        });
        creator.read(cx).listing(cx)
    });
    assert_eq!(again, listing);
}

/// The page design goes to `created/page`, and the main file uses it, with
/// the title page coming and going as it is turned on and off.
#[gpui_kit::test]
fn page_designs_are_applied_to_the_main_file(cx: &mut TestAppContext) {
    use ream_creators::page::{PageDesign, TitlePage};

    let latex = "\\documentclass[a4paper]{article}\n\\usepackage{amsmath}\n\\begin{document}\nHello.\n\\end{document}\n";
    let typst = "#set text(lang: \"en\")\n\n= Hello\n";
    let fixture = Fixture::new(&[("main.tex", latex), ("notes/main.typ", typst)], cx);
    let with_title = PageDesign {
        size: 12,
        title_page: Some(TitlePage {
            title: "Notes".into(),
            ..TitlePage::default()
        }),
        ..PageDesign::default()
    };
    let links = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let other_spelling = {
        let link = links.path().join("project");
        std::os::unix::fs::symlink(fixture.folder.path(), &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let other_spelling = {
        let _ = &links;
        fixture.folder.path().to_path_buf()
    };
    for (name, file, title_line) in [
        ("main.tex", "created/page.tex", "\\reamtitlepage"),
        ("notes/main.typ", "notes/created/page.typ", "#title-page()"),
    ] {
        fixture.open(name, cx);
        // Spelled otherwise than the project spells it, as temporary
        // folders are on macOS and Windows: here through a link.
        let main = other_spelling.join(name);
        fixture
            .update(cx, |this, window, cx| {
                this.save_page_design(&with_title, &main, false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let file = fixture.folder.path().join(file);
        assert_eq!(
            super::editable::kind_of_created(&file),
            Some(CreatedKind::Page)
        );
        let text = fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        });
        assert!(text.contains(title_line), "{text}");
        if name.ends_with(".tex") {
            assert!(
                text.contains("\\documentclass[12pt, a4paper]{article}"),
                "{text}"
            );
            assert!(text.contains("\\usepackage{fancyhdr}"), "{text}");
            let input = text.find("\\input{created/page}").unwrap();
            assert!(
                input > text.find("\\usepackage{fancyhdr}").unwrap(),
                "{text}"
            );
        } else {
            assert!(text.contains("#show: page-design"), "{text}");
        }

        fixture
            .update(cx, |this, window, cx| {
                this.save_page_design(&PageDesign::default(), &main, false, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let text = fixture.workspace.read_with(cx, |this, cx| {
            this.active_document().unwrap().read(cx).text(cx)
        });
        assert!(!text.contains(title_line), "{text}");
        let opened = ream_creators::open(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(opened.model::<PageDesign>().unwrap(), PageDesign::default());
    }
}

/// Slides go into Beamer documents only, into a file of their own, with
/// their pictures in the project, and open again as they were.
#[gpui_kit::test]
fn slides_are_inserted_and_open_again(cx: &mut TestAppContext) {
    use ream_creators::slides::{Deck, Layout, Slide};

    let beamer = "\\documentclass{beamer}\n\\begin{document}\n\\end{document}\n";
    let article = "\\documentclass{article}\n\\begin{document}\n\\end{document}\n";
    let fixture = Fixture::new(&[("talk.tex", beamer), ("paper/main.tex", article)], cx);
    let outside = tempfile::tempdir().unwrap();
    let picture = outside.path().join("plant.png");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/how-to/examples/figures/after.png"),
        &picture,
    )
    .unwrap();

    fixture.open("paper/main.tex", cx);
    fixture.update(cx, |this, window, cx| this.ask_for_slides(window, cx));
    let status = fixture
        .workspace
        .read_with(cx, |this, _| this.status.to_string());
    assert!(status.contains("Beamer"), "{status}");

    fixture.open("talk.tex", cx);
    let mut shown = Slide::new(Layout::Picture, "A plant", "- green");
    shown.picture = picture.to_string_lossy().into_owned();
    shown.notes = "Point at it".into();
    let deck = Deck {
        title: "Plants".into(),
        slides: vec![Slide::new(Layout::Title, "", ""), shown],
        ..Deck::default()
    };
    fixture
        .update(cx, |this, window, cx| this.save_slides(&deck, window, cx))
        .unwrap();
    cx.run_until_parked();
    let file = fixture.folder.path().join("created/slides/talk.tex");
    assert_eq!(
        super::editable::kind_of_created(&file),
        Some(CreatedKind::Slides)
    );
    assert!(fixture.folder.path().join("pictures/plant.png").exists());
    let text = fixture.workspace.read_with(cx, |this, cx| {
        this.active_document().unwrap().read(cx).text(cx)
    });
    assert!(text.contains("\\input{created/slides/talk}"), "{text}");
    let opened = ream_creators::open(&fs::read_to_string(&file).unwrap())
        .unwrap()
        .model::<Deck>()
        .unwrap();
    assert_eq!(opened.slides[1].picture, "../../pictures/plant.png");
    assert_eq!(opened.slides[1].notes, "Point at it");
    let again = super::slide_creator::with_full_paths(opened, &file);
    let creator = fixture.update(cx, |_, window, cx| {
        let deck = again.clone();
        cx.new(|cx| super::slide_creator::SlideCreator::new(&deck, window, cx))
    });
    let read = creator.read_with(cx, |it, cx| it.deck(cx));
    assert_eq!(read, again);
}

#[gpui_kit::test]
fn a_document_that_is_not_slides_asks_before_it_is_presented(cx: &mut TestAppContext) {
    let fixture = Fixture::new(
        &[
            ("letter.typ", "Dear reader"),
            ("talk.typ", "#set page(paper: \"presentation-16-9\")\nHello"),
        ],
        cx,
    );
    let before = cx.windows().len();
    fixture.open("letter.typ", cx);
    fixture.finish_build(cx);
    fixture.update(cx, |this, window, cx| this.present(Mode::Talk, window, cx));
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), before);
    fixture.update(cx, |this, window, cx| this.present(Mode::Talk, window, cx));
    cx.simulate_prompt_answer("Present");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), before + 1);
    let player = *cx.windows().last().unwrap();
    cx.simulate_keystrokes(player, "escape");
    cx.run_until_parked();
    // Slides start at once.
    fixture.open("talk.typ", cx);
    fixture.finish_build(cx);
    fixture.update(cx, |this, window, cx| this.present(Mode::Talk, window, cx));
    assert!(!cx.has_pending_prompt());
    assert_eq!(cx.windows().len(), before + 1);
}

#[gpui_kit::test]
fn restarting_after_an_update_closes_ream(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&[("a.txt", "a")], cx);
    fixture.open("a.txt", cx);
    let windows = cx.windows().len();
    fixture.update(cx, |this, _, cx| {
        this.newer = Some(ream_toolchain::updates::Newer {
            version: "99.0.0".parse().unwrap(),
            page: String::new(),
            assets: Vec::new(),
        });
        this.updating = Some(Updating::Ready);
        cx.notify();
    });
    let restart = |cx: &mut TestAppContext| {
        cx.update_window(fixture.window, |_, window, cx| {
            window.render_frame(cx);
            window.click("restart-ream", cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // It asks about unsaved changes first.
    fixture.type_text("x", cx);
    restart(cx);
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), windows);
    fixture.press(key!("s"), cx);
    restart(cx);
    assert_eq!(cx.windows().len(), windows - 1);
}
