use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString, Subscription, Task,
    Window,
};
use ream_collab::{SharedText, merge_texts};
use ream_project::{Recovery, TextFile, Unsaved};

use crate::{
    languages::language_of,
    shared_editor::{Changed, SharedEditor},
};

/// Keeps copies of unsaved text in case we crash. `None` if it cannot.
#[derive(Default)]
pub struct Backups(pub Option<Recovery>);

impl Global for Backups {}

/// An open text and the file it belongs to.
pub struct Document {
    file: Option<TextFile>,
    /// Tells documents without a file apart, from 1.
    pub number: usize,
    /// What the file held when we last read or wrote it.
    saved: String,
    dirty: bool,
    /// Someone deleted the file in Ream while this had unsaved text.
    deleted: bool,
    backup_id: Option<u64>,
    /// The next backup, if one is due.
    backup: Option<Task<()>>,
    pub editor: Entity<SharedEditor>,
    /// What it was opened as; for a text without a file, what it is built as.
    language: &'static str,
    _subscription: Subscription,
}

impl EventEmitter<Changed> for Document {}

impl Document {
    pub fn open(file: TextFile, text: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let language = language_of(file.path());
        Self::new(Some(file), text, language, window, cx)
    }

    /// A text without a file, in `language`: "typst" or "latex".
    pub fn untitled(
        text: &str,
        language: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(None, text.to_string(), language, window, cx)
    }

    fn new(
        file: Option<TextFile>,
        text: String,
        language: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shared = SharedText::new(&text).expect("a new document accepts any text");
        let editor = cx.new(|cx| SharedEditor::new(shared, language, window, cx));
        let subscription = cx.subscribe(&editor, |this, editor, _: &Changed, cx| {
            this.dirty = editor.read(cx).text() != this.saved;
            this.schedule_backup(cx);
            cx.emit(Changed);
            cx.notify();
        });
        let this = Self {
            file,
            number: 1,
            saved: text,
            deleted: false,
            dirty: false,
            backup_id: None,
            backup: None,
            editor,
            language,
            _subscription: subscription,
        };
        this.name_editor(cx);
        this
    }

    /// Brings back unsaved text after a crash. Undoing leads to the file as it
    /// is on disk.
    pub fn restore(id: u64, unsaved: Unsaved, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Unsaved { path, saved, text } = unsaved;
        let mut this = match path.as_deref().map(TextFile::open) {
            Some(Ok((file, disk))) => Self::open(file, disk, window, cx),
            _ => {
                let language = match path.as_deref() {
                    Some(path) => language_of(path),
                    None if text.contains("\\documentclass") => "latex",
                    None => "typst",
                };
                // Without its folder, the file needs a new place.
                let path = path.filter(|it| it.parent().is_some_and(Path::is_dir));
                let file = path.map(TextFile::missing);
                Self::new(file, String::new(), language, window, cx)
            }
        };
        this.saved = saved;
        this.dirty = true;
        this.backup_id = Some(id);
        this.editor
            .update(cx, |editor, cx| editor.replace_text(&text, window, cx));
        this
    }

    fn schedule_backup(&mut self, cx: &mut Context<Self>) {
        if self.backup.is_some() {
            return;
        }
        self.backup = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |this, cx| {
                this.backup = None;
                this.back_up(cx);
            })
            .ok();
        }));
    }

    fn back_up(&mut self, cx: &mut Context<Self>) {
        if !self.dirty {
            return self.forget_backup(cx);
        }
        let unsaved = Unsaved {
            path: self.path().map(Path::to_path_buf),
            saved: self.saved.clone(),
            text: self.text(cx),
        };
        let Some(recovery) = &mut cx.global_mut::<Backups>().0 else {
            return;
        };
        let id = *self.backup_id.get_or_insert_with(|| recovery.new_id());
        if let Err(error) = recovery.keep(id, &unsaved) {
            eprintln!("ream: cannot back up unsaved text: {error}");
        }
    }

    /// Call when the changes are saved or no longer wanted.
    pub fn forget_backup(&mut self, cx: &mut Context<Self>) {
        self.backup = None;
        if let (Some(id), Some(recovery)) = (self.backup_id.take(), &cx.global::<Backups>().0) {
            recovery.forget(id);
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.file.as_ref().map(TextFile::path)
    }

    /// Where the file is. Documents without one pretend to be somewhere, for
    /// the compiler.
    pub fn place(&self) -> PathBuf {
        match self.path() {
            Some(path) => path.to_path_buf(),
            None if self.language == "latex" => format!("/untitled-{}.tex", self.number).into(),
            None => format!("/untitled-{}.typ", self.number).into(),
        }
    }
}

/// Whether a path is the place of a text without a file, such as
/// `/untitled-2.tex`.
pub fn is_untitled(path: &Path) -> bool {
    path.parent() == Some(Path::new("/"))
        && path
            .file_name()
            .is_some_and(|it| it.to_string_lossy().starts_with("untitled-"))
}

impl Document {
    /// The editor is called after the file.
    fn name_editor(&self, cx: &mut Context<Self>) {
        let title = self.title();
        self.editor.update(cx, |editor, _| editor.name = title);
    }

    pub fn title(&self) -> SharedString {
        match self.path().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None if self.number > 1 => tr!("Untitled {number}", number = self.number).into(),
            None => tr!("Untitled").into(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text()
    }

    pub fn set_file(&mut self, file: TextFile, cx: &mut Context<Self>) {
        let language = language_of(file.path());
        self.file = Some(file);
        self.saved = String::new();
        self.dirty = true;
        self.name_editor(cx);
        self.editor
            .update(cx, |editor, cx| editor.set_language(language, cx));
        cx.notify();
    }

    /// Follows a file that was renamed.
    pub fn moved_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let language = language_of(&path);
        if let Some(file) = &mut self.file {
            file.set_path(path);
        }
        self.name_editor(cx);
        self.editor
            .update(cx, |editor, cx| editor.set_language(language, cx));
        if self.dirty {
            // The copy for a crash has to name the new path.
            self.schedule_backup(cx);
        }
        cx.notify();
    }

    /// Whether the file is no longer what Ream saved or read last.
    pub fn differs_from_saved(&mut self) -> bool {
        let saved = &self.saved;
        self.file
            .as_mut()
            .map(TextFile::read)
            .is_some_and(|disk| disk.is_ok_and(|disk| disk != *saved))
    }

    pub fn mark_deleted(&mut self) {
        self.deleted = true;
    }

    /// Whether saving would bring back a file that was deleted. Only the user
    /// decides about that.
    pub fn is_deleted(&self) -> bool {
        self.deleted && self.path().is_some_and(|it| !it.exists())
    }

    /// Whether saving would overwrite a change made by another program.
    pub fn conflicts_with_disk(&mut self, cx: &App) -> bool {
        let Some(Ok(disk)) = self.file.as_mut().map(TextFile::read) else {
            return false;
        };
        disk != self.saved && disk != self.text(cx)
    }

    pub fn save(&mut self, cx: &mut Context<Self>) -> io::Result<()> {
        let text = self.text(cx);
        let Some(file) = &self.file else {
            return Err(io::Error::other(tr!("the document has no file yet")));
        };
        file.save(&text)?;
        self.saved = text;
        self.dirty = false;
        self.deleted = false;
        self.forget_backup(cx);
        cx.notify();
        Ok(())
    }

    /// Takes over the text on disk, together with what is not saved yet.
    pub fn merge_with_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty {
            return self.reload(window, cx);
        }
        let Some(Ok(disk)) = self.file.as_mut().map(TextFile::read) else {
            return;
        };
        if let Ok(merged) = merge_texts(&self.saved, &self.text(cx), &disk) {
            self.saved = disk;
            self.editor
                .update(cx, |editor, cx| editor.replace_text(&merged, window, cx));
        }
    }

    /// Replaces the text in the file and then here. The change can be undone.
    pub fn write(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Err(io::Error::other(tr!("the document has no file yet")));
        };
        file.save(text)?;
        self.saved = text.to_string();
        self.editor
            .update(cx, |editor, cx| editor.replace_text(text, window, cx));
        Ok(())
    }

    /// Takes over a change made by another program, unless that would lose
    /// edits made here. The change can be undone.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty {
            return;
        }
        let Some(Ok(disk)) = self.file.as_mut().map(TextFile::read) else {
            return;
        };
        if disk != self.saved {
            self.editor
                .update(cx, |editor, cx| editor.replace_text(&disk, window, cx));
            self.saved = disk;
        }
    }
}
