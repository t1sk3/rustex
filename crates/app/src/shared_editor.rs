use std::{iter, ops::Range, path::PathBuf, rc::Rc, time::Duration};

use anyhow::{Context as _, Result};
use gpui_kit::{
    App, AppContext as _, Bounds, ClipboardEntry, ContentMask, Context, DragMoveEvent, Entity,
    EventEmitter, ExternalPaths, FocusHandle, Focusable, Hsla, Image, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TextAlign,
    TextRun, Window,
    base::input::{
        Diagnostic, DiagnosticSeverity, Enter, Escape, IndentInline, InputEditsEvent,
        OutdentInline, Paste, Position, RangeDecoration, RangeDecorationCollection,
        RangeDecorationStyle, Redo, RopeExt as _, TextDecoration, TextDecorationCollection, Undo,
        highlight_characters,
    },
    canvas,
    component::{
        ActiveTheme as _, Theme,
        input::{Editor, EditorState, default_context_menu},
    },
    div, fill, point,
    prelude::FluentBuilder as _,
    px, size, white,
};
use ream_collab::SharedText;
use ream_language::{Builtin, Snippet};
use ream_project::TextEdit;
use ream_typeset::Problem;
use similar::{DiffTag, TextDiff};

use crate::vim::Vim;
use crate::{
    language_server::{LanguageFeatures, Offered},
    languages::bibtex,
    text_commands::{self, Change, Selection},
    workspace::{AddComment, EditIncluded, Editable, comment_color},
};

pub use mistakes::Findings;
use mistakes::{Accept, Correct, Learn, Mistakes, add_suggestions};
use stops::Stops;

gpui_kit::actions!(
    editor,
    [
        ToggleLineComment,
        SelectNextOccurrence,
        SelectLine,
        DeleteLine,
        InsertLineBelow,
        MoveLineUp,
        MoveLineDown,
        DuplicateLineUp,
        DuplicateLineDown,
        Bold,
        Italic,
        Underline,
        Formula
    ]
);

/// The text changed, by whoever.
pub struct Changed;

#[derive(Debug, Clone, PartialEq)]
pub enum About {
    Comments(Vec<u64>),
    Grammar(String),
}

/// What the mouse does above the text.
#[derive(Debug, Clone, PartialEq)]
pub enum Pointed {
    /// It is on text that we can say something about at that place.
    At(About, Point<Pixels>),
    Nothing,
    /// The user types, clicks or scrolls.
    Busy,
}

/// Files were dropped at the caret.
pub struct Dropped(pub Vec<PathBuf>);

/// Ctrl+click (Cmd+click on macOS) on a line that includes a file: the
/// line, which the workspace opens.
pub struct Followed(pub String);

/// Text was clicked to see it in the preview: its offset, and its line from 1.
pub struct Located(pub usize, pub usize);

/// A picture came from the clipboard.
pub struct PastedPicture(pub Image);

/// A file of the project that the mouse carries.
#[derive(Clone)]
pub struct DraggedFile(pub PathBuf);

impl Render for DraggedFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.0.file_name().unwrap_or_default().to_string_lossy();
        div()
            .px_2()
            .py_0p5()
            .rounded_md()
            .text_sm()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(name.into_owned())
    }
}

/// Where a collaborator is in the document, in bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerCaret {
    pub anchor: usize,
    pub head: usize,
    pub color: Hsla,
    pub name: SharedString,
}

/// An editor whose text can be changed by others while the user types.
///
/// The document ([`SharedText`]) is the source of truth for merging and undo;
/// the editor mirrors it. Edits flow in exactly two directions: typed edits
/// are recorded in the document, and merged edits are replayed in the editor.
pub struct SharedEditor {
    state: Entity<EditorState>,
    doc: SharedText,
    /// What screen readers call it.
    pub name: SharedString,
    /// What a creator of Ream can edit again at an offset, for the menu.
    pub editable: Option<Editable>,
    /// Replayed edits whose editor events have not come back yet. The editor
    /// sends one event for each.
    replayed: usize,
    /// Updates held back while an input method is composing a character.
    waiting: Vec<Vec<u8>>,
    peers: Vec<PeerCaret>,
    peer_selections: RangeDecorationCollection,
    /// Text with comments, by their number.
    comments: Vec<(u64, Range<usize>)>,
    comment_marks: RangeDecorationCollection,
    /// Those under the mouse.
    pointed: Option<About>,
    /// The user may only look.
    read_only: bool,
    language: &'static str,
    colors: TextDecorationCollection,
    /// Where the files that the mouse carries would go.
    drop_at: Option<usize>,
    /// The mouse is on a line that includes a file, with Ctrl held.
    on_link: bool,
    /// What suggestions left to fill in.
    stops: Stops,
    offered: Offered,
    builtin: Option<Builtin>,
    mistakes: Mistakes,
    vim: Vim,
    _keys: Subscription,
    _subscriptions: [Subscription; 3],
}

/// Undoes or redoes something.
type Step = fn(&mut SharedText) -> Result<Vec<TextEdit>>;

impl EventEmitter<Changed> for SharedEditor {}
impl EventEmitter<Pointed> for SharedEditor {}
impl EventEmitter<Dropped> for SharedEditor {}
impl EventEmitter<Followed> for SharedEditor {}
impl EventEmitter<Located> for SharedEditor {}
impl EventEmitter<PastedPicture> for SharedEditor {}

impl SharedEditor {
    pub fn new(
        doc: SharedText,
        language: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .searchable(true)
                .line_number(true)
                .default_value(doc.text())
        });
        let peer_selections = state.update(cx, |state, cx| {
            state.create_range_decorations_collection(Vec::new(), cx)
        });
        let comment_marks = state.update(cx, |state, cx| {
            state.create_range_decorations_collection(Vec::new(), cx)
        });
        let mistakes = Mistakes::new(&state, cx);
        let colors = state.update(cx, |state, cx| {
            state.create_decorations_collection(Vec::new(), cx)
        });
        let subscriptions = [
            cx.subscribe_in(&state, window, Self::on_edits),
            cx.observe_in(&state, window, |this, _, window, cx| {
                if !this.waiting.is_empty() {
                    // The edit that ended a composition may still be queued
                    // behind this notification; merge only after it.
                    cx.defer_in(window, Self::receive_waiting);
                }
                this.show_held_mistake(cx);
                cx.notify();
            }),
            cx.observe_global::<Theme>(Self::color_bibliography),
        ];
        let mut this = Self {
            state,
            doc,
            name: tr!("Text").into(),
            editable: None,
            replayed: 0,
            waiting: Vec::new(),
            peers: Vec::new(),
            peer_selections,
            comments: Vec::new(),
            comment_marks,
            pointed: None,
            read_only: false,
            language,
            colors,
            drop_at: None,
            on_link: false,
            stops: Stops::default(),
            offered: Offered::default(),
            builtin: None,
            mistakes,
            vim: Vim::default(),
            _keys: Self::listen_for_vim(window, cx),
            _subscriptions: subscriptions,
        };
        this.color_bibliography(cx);
        this
    }

    /// Changes by others still arrive.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            self.state
                .update(cx, |state, cx| state.set_readonly(read_only, cx));
            cx.notify();
        }
    }

    pub fn text(&self) -> String {
        self.doc.text()
    }

    /// The offset under the mouse, and its line from 1.
    fn place_at(&self, place: Point<Pixels>, cx: &App) -> (usize, usize) {
        let state = self.state.read(cx);
        let (offset, _) = state.index_for_mouse_position(place);
        let line = state.text().offset_to_position(offset).line as usize + 1;
        (offset, line)
    }

    /// The line under the mouse if it includes a file.
    fn link_at(&self, place: Point<Pixels>, cx: &App) -> Option<String> {
        let (offset, _) = self.state.read(cx).index_for_mouse_position(place);
        let text = self.text();
        let offset = offset.min(text.len());
        let start = text[..offset].rfind('\n').map_or(0, |it| it + 1);
        let end = text[offset..]
            .find('\n')
            .map_or(text.len(), |it| offset + it);
        let line = &text[start..end];
        ream_creators::included(line).map(|_| line.to_owned())
    }

    #[cfg(test)]
    pub fn marks(&self, cx: &App) -> usize {
        let marks = self.state.read(cx).diagnostics();
        marks.map_or(0, |marks| marks.iter().count())
    }

    #[cfg(test)]
    pub fn bounds(&self, cx: &App) -> Bounds<Pixels> {
        self.state.read(cx).input_bounds()
    }

    /// Where a line is on the screen, counted from 1.
    #[cfg(test)]
    pub fn position_of_line(&self, line: usize, cx: &App) -> Point<Pixels> {
        let bounds = self.bounds(cx);
        let below = (0..f32::from(bounds.size.height) as usize)
            .map(|y| bounds.origin + gpui_kit::point(bounds.size.width / 2., px(y as f32)));
        let mut on_line = below.filter(|it| self.place_at(*it, cx).1 == line);
        on_line.nth(3).expect("the line is on the screen")
    }

    #[cfg(test)]
    pub fn is_searching(&self, cx: &App) -> bool {
        self.state.read(cx).search_session().open
    }

    /// Colours BibTeX, which has no grammar that the editor could use itself.
    fn color_bibliography(&mut self, cx: &mut Context<Self>) {
        if self.language != "bibtex" {
            return;
        }
        let theme = cx.theme().highlight_theme.clone();
        let decorations = bibtex::highlight(&self.doc.text())
            .into_iter()
            .filter_map(|(range, style)| {
                Some(TextDecoration::new(range, theme.style.syntax.style(style)?))
            })
            .collect();
        self.colors.set(decorations, cx);
    }

    pub fn set_language(&mut self, language: &'static str, cx: &mut Context<Self>) {
        self.language = language;
        self.colors.clear(cx);
        self.color_bibliography(cx);
        self.state
            .update(cx, |state, cx| state.set_highlighter(language, cx));
    }

    /// Completion and help while typing, or neither.
    pub fn set_language_features(
        &mut self,
        features: Option<LanguageFeatures>,
        cx: &mut Context<Self>,
    ) {
        self.builtin = features.as_ref().map(|it| it.builtin.clone());
        self.offered = features
            .as_ref()
            .map(|it| it.offered.clone())
            .unwrap_or_default();
        self.state.update(cx, |state, _| {
            let (completion, hover) = features.map(LanguageFeatures::providers).unzip();
            let lsp = state.lsp_mut();
            lsp.completion_provider = completion;
            lsp.set_completion_highlighter(Rc::new(highlight_characters));
            lsp.hover_provider = hover;
        });
    }

    /// Changes the text as if typed, touching only what differs.
    pub fn replace_text(&mut self, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let old = self.doc.text();
        let edit = TextEdit::new(0..old.len(), new).trimmed(&old);
        if !edit.is_empty() {
            self.state.update(cx, |state, cx| {
                let caret = edit.map_offset(state.cursor());
                apply_edit(state, &edit, window, cx);
                state.set_selected_range(caret..caret, cx);
            });
        }
    }

    /// Like [`Self::replace_text`] for changes in many places. Comments and
    /// the carets of others between them stay where they are.
    pub fn change_lines(&mut self, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let edits = line_edits(&self.doc.text(), new);
        self.state.update(cx, |state, cx| {
            let mut caret = state.cursor();
            // From the back, so that the places of the others stay right.
            for edit in edits.iter().rev() {
                caret = edit.map_offset(caret);
                apply_edit(state, edit, window, cx);
            }
            state.set_selected_range(caret..caret, cx);
        });
    }

    /// Puts text in the place of the selection, as if typed.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_range(self.state.read(cx).selected_range(), text, window, cx);
    }

    /// Replaces a part of the text and puts the caret behind it.
    pub fn replace_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let edit = TextEdit::new(range, text);
        self.state.update(cx, |state, cx| {
            let caret = edit.range.start + text.len();
            apply_edit(state, &edit, window, cx);
            state.set_selected_range(caret..caret, cx);
        });
    }

    /// Changes the text with one of the [`text_commands`]. Returns whether it
    /// did anything.
    fn command(
        &mut self,
        command: impl FnOnce(&str, &[Selection]) -> Option<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = self.state.read(cx);
        if self.read_only || state.is_composing() {
            return false;
        }
        let text = state.text().to_string();
        let Some(change) = command(&text, &state.selections()) else {
            return false;
        };
        self.state.update(cx, |state, cx| {
            // From the back, so that the places of the others stay right.
            for edit in change.edits.iter().rev() {
                apply_edit(state, edit, window, cx);
            }
            state.set_selections(change.selections, cx);
        });
        true
    }

    fn select(
        &mut self,
        select: impl FnOnce(&str, &[Selection]) -> Option<Vec<Selection>>,
        cx: &mut Context<Self>,
    ) {
        self.state.update(cx, |state, cx| {
            let text = state.text().to_string();
            if let Some(selections) = select(&text, &state.selections()) {
                state.set_selections(selections, cx);
                cx.notify();
            }
        });
    }

    /// Puts code around the selection, if the language has any for that.
    fn wrap(
        &mut self,
        latex: (&str, &str),
        typst: (&str, &str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (before, after) = match self.language {
            "latex" => latex,
            "typst" => typst,
            _ => return,
        };
        self.command(
            |text, selections| Some(text_commands::wrap(text, selections, before, after)),
            window,
            cx,
        );
    }

    fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sign = match self.language {
            "latex" | "bibtex" => "%",
            "typst" => "//",
            _ => return,
        };
        self.command(
            |text, selections| Some(text_commands::toggle_comment(text, selections, sign)),
            window,
            cx,
        );
    }

    fn close_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let close = |text: &str, selections: &[Selection]| match selections {
            [(range, _)] if range.is_empty() => text_commands::close_environment(text, range.end),
            _ => None,
        };
        self.language == "latex" && self.command(close, window, cx)
    }

    /// Puts the caret at the start of a line, counted from 1.
    pub fn go_to_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let position = Position::new(line.saturating_sub(1) as u32, 0);
            state.set_cursor_position(position, window, cx);
            state.focus(window, cx);
        });
    }

    /// Where the caret is, in bytes and as a line counted from 1.
    pub fn caret(&self, cx: &App) -> (usize, usize) {
        let state = self.state.read(cx);
        let line = state.cursor_position().line as usize + 1;
        (state.cursor(), line)
    }

    pub fn go_to_offset(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.show_offset(offset, window, cx);
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Moves the caret and scrolls to it, and leaves the focus where it is.
    pub fn show_offset(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let position = state
                .text()
                .offset_to_position(offset.min(state.text().len()));
            state.set_cursor_position(position, window, cx);
        });
    }

    /// Marks problems in the text. Those without a range mark their line.
    pub fn show_problems(&mut self, problems: &[&Problem], cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let text = state.text().clone();
            let Some(marks) = state.diagnostics_mut() else {
                return;
            };
            marks.reset(&text);
            for problem in problems {
                let Some(place) = &problem.place else {
                    continue;
                };
                let range = place.range.clone().unwrap_or_else(|| {
                    let row = place.line.saturating_sub(1);
                    text.line_start_offset(row)..text.line_end_offset(row)
                });
                let [start, end] =
                    [range.start, range.end].map(|at| text.offset_to_position(at.min(text.len())));
                let severity = if problem.is_error {
                    DiagnosticSeverity::Error
                } else {
                    DiagnosticSeverity::Warning
                };
                marks.push(
                    Diagnostic::new(start..end, problem.message.clone()).with_severity(severity),
                );
            }
            cx.notify();
        });
    }

    /// Merges a collaborator's update. Must run in an update of its own, so
    /// that edits typed before it have reached the document.
    pub fn receive(
        &mut self,
        update: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.state.read(cx).is_composing() {
            self.waiting.push(update);
            return Ok(());
        }
        let edits = self.doc.import(&update)?;
        self.replay(edits, false, window, cx);
        Ok(())
    }

    /// Continues with a copy of a shared document. Text that differs from it
    /// counts as typed here.
    pub fn join(&mut self, doc: SharedText) -> Result<()> {
        let text = self.doc.text();
        self.doc = doc;
        let shared = self.doc.text();
        self.record(TextEdit::new(0..shared.len(), text))
    }

    pub fn document(&self) -> &SharedText {
        &self.doc
    }

    pub fn select_bytes(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_selected_range(range, cx));
    }

    /// The fixed and the moving end of the selection, in bytes.
    pub fn selection(&self, cx: &App) -> (usize, usize) {
        let state = self.state.read(cx);
        let (range, head) = (state.selected_range(), state.cursor());
        let anchor = if head == range.start {
            range.end
        } else {
            range.start
        };
        (anchor, head)
    }

    #[cfg(test)]
    pub fn peers(&self) -> &[PeerCaret] {
        &self.peers
    }

    pub fn set_peers(&mut self, peers: Vec<PeerCaret>, cx: &mut Context<Self>) {
        self.peers = peers;
        self.show_peer_selections(cx);
        cx.notify();
    }

    pub fn comments(&self) -> &[(u64, Range<usize>)] {
        &self.comments
    }

    pub fn set_comments(&mut self, comments: Vec<(u64, Range<usize>)>, cx: &mut Context<Self>) {
        self.comments = comments;
        self.show_comments(cx);
        cx.notify();
    }

    fn point(&mut self, place: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let mut found = None;
        let mut below = None;
        if let Some(place) = place {
            let (offset, _) = state.index_for_mouse_position(place);
            let here = self.comments.iter().filter(|it| it.1.contains(&offset));
            let comments: Vec<_> = here.map(|it| it.0).collect();
            found = if comments.is_empty() {
                self.remark_at(offset, cx).map(About::Grammar)
            } else {
                Some(About::Comments(comments))
            };
            // Beside the mouse, but not on the line that is being read.
            let line = state.range_to_bounds(&(offset..offset));
            below = line.map(|it| point(place.x, it.bottom() + px(4.)));
        }
        if found != self.pointed {
            self.pointed.clone_from(&found);
            cx.emit(match found.zip(below) {
                Some((about, below)) => Pointed::At(about, below),
                None => Pointed::Nothing,
            });
        }
    }

    fn drag_over<T: 'static>(&mut self, event: &DragMoveEvent<T>, cx: &mut Context<Self>) {
        let place = event.event.position;
        let is_here = event.bounds.contains(&place) && !self.read_only;
        let at = is_here.then(|| self.state.read(cx).index_for_mouse_position(place).0);
        if self.drop_at != at {
            self.drop_at = at;
            cx.notify();
        }
    }

    fn drop_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.drop_at = None;
        if self.read_only || files.is_empty() {
            return;
        }
        let place = window.mouse_position();
        self.state.update(cx, |state, cx| {
            let (at, _) = state.index_for_mouse_position(place);
            state.set_selected_range(at..at, cx);
            state.focus(window, cx);
        });
        cx.emit(Dropped(files));
        cx.notify();
    }

    fn stop_pointing(&mut self, cx: &mut Context<Self>) {
        self.pointed = None;
        cx.emit(Pointed::Busy);
    }

    /// A click with the right button outside the selection moves the caret, so
    /// that the menu is about the text under the mouse.
    fn prepare_menu(&mut self, place: Point<Pixels>, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let (offset, _) = state.index_for_mouse_position(place);
            let range = state.selected_range();
            if range.is_empty() || !(range.start..=range.end).contains(&offset) {
                state.set_selected_range(offset..offset, cx);
            }
        });
        self.suggest(cx);
    }

    fn show_comments(&self, cx: &mut Context<Self>) {
        let marks = self.comments.iter().filter(|it| !it.1.is_empty());
        let marks = marks.map(|(_, range)| {
            RangeDecoration::new(range.clone())
                .with_style(RangeDecorationStyle::Fill)
                .with_color(comment_color().opacity(0.25))
        });
        self.comment_marks.set(marks.collect(), cx);
    }

    fn receive_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).is_composing() {
            return;
        }
        for update in std::mem::take(&mut self.waiting) {
            match self.doc.import(&update) {
                Ok(edits) => self.replay(edits, false, window, cx),
                Err(error) => eprintln!("ream: ignored an update: {error:#}"),
            }
        }
    }

    fn on_edits(
        &mut self,
        _: &Entity<EditorState>,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.replayed > 0 {
            self.replayed -= 1;
            return;
        }
        let mut taken = None;
        for (edit, after) in event.edits() {
            let edit = TextEdit::new(
                edit.start_byte..edit.old_end_byte,
                after.slice(edit.start_byte..edit.new_end_byte).to_string(),
            );
            let snippet = self.offered.take(&edit.new_text);
            taken = snippet.map(|it| (edit.range.clone(), it));
            if let Err(error) = self.record(edit) {
                // Only possible if the editor and the document disagree.
                eprintln!("ream: lost an edit: {error:#}");
                debug_assert!(false, "the editor and the document disagree");
            }
        }
        self.show_peer_selections(cx);
        if !self.comments.is_empty() {
            self.show_comments(cx);
        }
        self.color_bibliography(cx);
        cx.emit(Changed);
        cx.notify();
        if let Some((range, snippet)) = taken {
            self.fill_in(range, &snippet, window, cx);
        }
    }

    /// Takes pictures and files from the clipboard. Returns whether there was
    /// one. Text is for the editor itself.
    fn paste_files(&mut self, cx: &mut Context<Self>) -> bool {
        if self.read_only || !matches!(self.language, "latex" | "typst") {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let entries = item.into_entries().collect::<Vec<_>>();
        // File managers also give the names as text.
        let files = entries.iter().find_map(|it| match it {
            ClipboardEntry::ExternalPaths(files) => Some(files.paths().to_vec()),
            _ => None,
        });
        if let Some(files) = files.filter(|it| !it.is_empty()) {
            cx.emit(Dropped(files));
            return true;
        }
        let has_text = |it: &ClipboardEntry| match it {
            ClipboardEntry::String(text) => !text.text().is_empty(),
            _ => false,
        };
        if entries.iter().any(has_text) {
            return false;
        }
        let picture = entries.into_iter().find_map(|it| match it {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        });
        let Some(picture) = picture else { return false };
        cx.emit(PastedPicture(picture));
        true
    }

    /// Puts code with places to fill in at the caret, and goes to the first.
    pub fn insert_form(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let range = self.state.read(cx).selected_range();
        let text = self.doc.text();
        let line = &text[text[..range.start].rfind('\n').map_or(0, |it| it + 1)..range.start];
        let indent = &line[..line.len() - line.trim_start().len()];
        let snippet = Snippet::parse_indented(code, indent);
        self.replace_range(range.clone(), &snippet.text, window, cx);
        self.state.update(cx, |state, cx| state.focus(window, cx));
        cx.defer_in(window, move |this, window, cx| {
            // Once the editor has reported the new text.
            this.fill_in(range, &snippet, window, cx);
        });
    }

    /// Goes to the first place of a suggestion that just replaced `range`,
    /// and makes the changes that come with it.
    fn fill_in(
        &mut self,
        range: Range<usize>,
        snippet: &Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut start = range.start;
        if !snippet.edits.is_empty() && !self.read_only {
            let mut edits = snippet.edits.clone();
            edits.sort_by_key(|(it, _)| std::cmp::Reverse(it.start));
            let grown = snippet.text.len() as isize - range.len() as isize;
            let text = self.doc.text();
            self.state.update(cx, |state, cx| {
                // From the back, so that the places of the others stay right.
                for (place, new_text) in edits {
                    let place = if place.start >= range.end {
                        place.start.saturating_add_signed(grown)
                            ..place.end.saturating_add_signed(grown)
                    } else {
                        place
                    };
                    if place.end > text.len()
                        || !text.is_char_boundary(place.start)
                        || !text.is_char_boundary(place.end)
                    {
                        continue;
                    }
                    if place.end <= start {
                        start = start - place.len() + new_text.len();
                    }
                    apply_edit(state, &TextEdit::new(place, new_text), window, cx);
                }
                let caret = start + snippet.text.len();
                state.set_selected_range(caret..caret, cx);
            });
        }
        let is_block = snippet.text.contains('\n');
        if let Some(places) = self.stops.start(start, &snippet.stops, is_block) {
            self.go_to_places(places, window, cx);
        }
    }

    fn go_to_places(
        &mut self,
        places: Vec<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.doc.text();
        let is_name = places.first().is_some_and(|it| {
            let builtin = self.builtin.as_ref();
            it.is_empty() && builtin.is_some_and(|builtin| builtin.expects_name(&text, it.start))
        });
        self.state.update(cx, |state, cx| {
            let places = places.into_iter().map(|it| (it, false));
            state.set_selections(places.collect(), cx);
            if is_name {
                state.show_completions(window, cx);
            }
            cx.notify();
        });
    }

    /// What Tab does besides indenting: takes the suggestion, or goes to the
    /// next place to fill in. Returns whether there was any.
    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.state.read(cx);
        if self.read_only || state.is_composing() {
            return false;
        }
        if !back && state.completion_menu_state().open {
            let enter = Enter {
                secondary: false,
                shift: false,
            };
            window.dispatch_action(Box::new(enter), cx);
            return true;
        }
        let Some(places) = self.stops.step(state.cursor(), back) else {
            return false;
        };
        self.go_to_places(places, window, cx);
        true
    }

    fn record(&mut self, mut edit: TextEdit) -> Result<()> {
        // A finished input method composition arrives as a replacement of the
        // whole document.
        if !edit.range.is_empty() && !edit.new_text.is_empty() {
            let text = self.doc.text();
            let replaced = text
                .get(edit.range.clone())
                .context("the edit does not fit the document")?;
            edit = edit.trimmed(replaced);
        }
        if edit.is_empty() {
            return Ok(());
        }
        self.move_peers(&edit);
        self.doc.apply_local(&[edit])
    }

    fn move_peers(&mut self, edit: &TextEdit) {
        self.stops.follow(edit);
        for peer in &mut self.peers {
            peer.anchor = edit.map_offset(peer.anchor);
            peer.head = edit.map_offset(peer.head);
        }
        for (_, range) in &mut self.comments {
            // Text typed right before or after it does not belong to it.
            let start = if edit.range.end <= range.start {
                range.start - edit.range.len() + edit.new_text.len()
            } else {
                edit.map_offset(range.start)
            };
            let end = if edit.range.start >= range.end {
                range.end
            } else {
                edit.map_offset(range.end)
            };
            *range = start..end.max(start);
        }
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(SharedText::undo, window, cx);
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(SharedText::redo, window, cx);
    }

    /// Returns where the last change starts.
    fn step_history(
        &mut self,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.read_only || self.state.read(cx).is_composing() {
            return None;
        }
        self.stops.clear();
        match step(&mut self.doc) {
            Ok(edits) => {
                let start = edits.last().map(|it| it.range.start);
                self.replay(edits, true, window, cx);
                start
            }
            Err(error) => {
                eprintln!("ream: undo failed: {error:#}");
                None
            }
        }
    }

    /// Repeats edits from the document in the editor. Undo moves the caret to
    /// the change; a collaborator's edit must leave caret and scrolling alone.
    fn replay(
        &mut self,
        edits: Vec<TextEdit>,
        follow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            return;
        }
        self.state.update(cx, |state, cx| {
            let mut selections = state.selections();
            let scroll = state.scroll_y_f64();
            // The text at the top of the view stays there: lines that others
            // add or remove above it move the view along.
            let bounds = state.input_bounds();
            let mut top = state
                .index_for_mouse_position(bounds.origin + point(px(1.), px(1.)))
                .0;
            let mut lines_above = 0_i64;
            for edit in &edits {
                if edit.range.end <= top {
                    let removed = state.text().slice(edit.range.clone()).to_string();
                    lines_above += lines_in(&edit.new_text) - lines_in(&removed);
                }
                top = edit.map_offset(top);
                apply_edit(state, edit, window, cx);
            }
            let line_height = state
                .line_height()
                .map_or(0., |it| f64::from(f32::from(it)));
            let scroll = scroll - lines_above as f64 * line_height;
            if follow {
                let caret = edits
                    .last()
                    .map_or(0, |edit| edit.range.start + edit.new_text.len());
                state.set_selected_range(caret..caret, cx);
            } else {
                for (range, _) in &mut selections {
                    for edit in &edits {
                        *range = edit.map_offset(range.start)..edit.map_offset(range.end);
                    }
                }
                state.set_selections(selections, cx);
                state.set_scroll_y_f64(scroll, cx);
            }
        });
        debug_assert_eq!(self.state.read(cx).text().to_string(), self.doc.text());
        self.replayed += edits.len();
        for edit in &edits {
            self.move_peers(edit);
        }
        self.show_peer_selections(cx);
        if !self.comments.is_empty() {
            self.show_comments(cx);
        }
        self.color_bibliography(cx);
        cx.emit(Changed);
    }

    fn show_peer_selections(&self, cx: &mut Context<Self>) {
        let selections = self
            .peers
            .iter()
            .filter(|peer| peer.anchor != peer.head)
            .map(|peer| {
                let range = peer.anchor.min(peer.head)..peer.anchor.max(peer.head);
                RangeDecoration::new(range)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(peer.color.opacity(0.25))
            })
            .collect();
        self.peer_selections.set(selections, cx);
    }
}

/// Says whose caret this is, above it or else below.
fn paint_name(
    name: SharedString,
    caret: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: name.len(),
        font: window.text_style().font(),
        color: white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(name, px(11.), &[run], None);
    let height = px(15.);
    let above = caret.origin.y - height;
    let top = if above < window.content_mask().bounds.origin.y {
        caret.bottom()
    } else {
        above
    };
    let origin = point(caret.origin.x, top);
    let label = Bounds::new(origin, size(line.width + px(6.), height));
    window.paint_quad(fill(label, color));
    line.paint(
        origin + point(px(3.), px(0.)),
        height,
        TextAlign::Left,
        None,
        window,
        cx,
    )
    .ok();
}

/// What to change in which lines, from the first to the last. All places are
/// those in `old`.
fn line_edits(old: &str, new: &str) -> Vec<TextEdit> {
    let difference = TextDiff::configure()
        // A rough result is better than a window that hangs.
        .timeout(Duration::from_millis(500))
        .diff_lines(old, new);
    let starts = |text: &str| {
        let mut end = 0;
        let ends = text.split_inclusive('\n').map(move |line| {
            end += line.len();
            end
        });
        iter::once(0).chain(ends).collect::<Vec<_>>()
    };
    let (old_starts, new_starts) = (starts(old), starts(new));
    let edit = |old_lines: Range<usize>, new_lines: Range<usize>| {
        let range = old_starts[old_lines.start]..old_starts[old_lines.end];
        let text = &new[new_starts[new_lines.start]..new_starts[new_lines.end]];
        TextEdit::new(range.clone(), text).trimmed(&old[range])
    };
    let mut edits = Vec::new();
    for operation in difference.ops() {
        let (tag, old_lines, new_lines) = operation.as_tag_tuple();
        if tag == DiffTag::Equal {
            continue;
        }
        if old_lines.len() == new_lines.len() {
            // Such as lines that are only indented.
            let pairs = old_lines.zip(new_lines);
            edits.extend(pairs.map(|(a, b)| edit(a..a + 1, b..b + 1)));
        } else {
            edits.push(edit(old_lines, new_lines));
        }
    }
    edits.retain(|it| !it.is_empty());
    edits
}

fn lines_in(text: &str) -> i64 {
    text.matches('\n').count() as i64
}

fn apply_edit(
    state: &mut EditorState,
    edit: &TextEdit,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    let text = state.text();
    let range = lsp_types::Range::new(
        text.offset_to_position(edit.range.start),
        text.offset_to_position(edit.range.end),
    );
    let edit = lsp_types::TextEdit::new(range, edit.new_text.clone());
    // Otherwise it would refuse changes by others as well.
    let is_readonly = !state.is_editable();
    state.set_readonly(false, cx);
    state.apply_lsp_edits(&vec![edit], window, cx);
    state.set_readonly(is_readonly, cx);
}

impl Focusable for SharedEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for SharedEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        let peers = self.peers.clone();
        let (drop_at, drop_color) = (self.drop_at, cx.theme().primary);
        let menu_state = self.state.clone();
        let block = self.block_caret(window, cx);
        let this = cx.weak_entity();
        div()
            .id("shared-editor")
            .relative()
            .size_full()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let is_dragging = event.pressed_button.is_some();
                this.point((!is_dragging).then_some(event.position), cx);
                let on_link = !is_dragging
                    && event.modifiers.secondary(cx)
                    && this.link_at(event.position, cx).is_some();
                if on_link != this.on_link {
                    this.on_link = on_link;
                    cx.notify();
                }
            }))
            .when(self.on_link, |it| it.cursor_pointer())
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                if !is_over {
                    this.point(None, cx);
                }
            }))
            .on_scroll(cx.listener(|this, _, _, cx| this.stop_pointing(cx)))
            .capture_key_down(cx.listener(|this, _, _, cx| this.stop_pointing(cx)))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.stop_pointing(cx);
                if event.button == MouseButton::Right {
                    this.prepare_menu(event.position, cx);
                }
                if event.button == MouseButton::Left && event.modifiers.secondary(cx) {
                    if let Some(line) = this.link_at(event.position, cx) {
                        cx.stop_propagation();
                        this.on_link = false;
                        cx.emit(Followed(line));
                    } else if event.click_count == 1
                        // With these, a click adds carets or selects.
                        && !event.modifiers.alt
                        && !event.modifiers.shift
                    {
                        // The editor still puts the caret there.
                        let (offset, line) = this.place_at(event.position, cx);
                        cx.emit(Located(offset, line));
                    }
                }
            }))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.drag_over(event, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedFile>, _, cx| {
                    this.drag_over(event, cx);
                }),
            )
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.drop_files(files.paths().to_vec(), window, cx);
            }))
            .on_drop(cx.listener(|this, file: &DraggedFile, window, cx| {
                this.drop_files(vec![file.0.clone()], window, cx);
            }))
            // The editor's own history does not know whose edit is whose.
            .capture_action(cx.listener(|this, _: &Paste, _, cx| {
                if this.paste_files(cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Undo, window, cx| {
                cx.stop_propagation();
                this.undo(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Redo, window, cx| {
                cx.stop_propagation();
                this.redo(window, cx);
            }))
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                let is_plain = !action.secondary && !action.shift;
                let has_menu = this.state.read(cx).completion_menu_state().open;
                if is_plain && !has_menu && this.close_environment(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.tab(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if this.tab(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if !this.state.read(cx).completion_menu_state().open {
                    this.stops.clear();
                }
            }))
            .on_action(cx.listener(|this, it: &Correct, window, cx| this.correct(it, window, cx)))
            .on_action(cx.listener(|this, it: &Learn, _, cx| this.learn(it, cx)))
            .on_action(cx.listener(|this, it: &Accept, _, cx| this.accept(it, cx)))
            .on_action(cx.listener(|this, _: &ToggleLineComment, window, cx| {
                this.toggle_comment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextOccurrence, _, cx| {
                this.select(text_commands::select_next, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLine, _, cx| {
                this.select(|text, it| Some(text_commands::select_lines(text, it)), cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| {
                let delete = |text: &str, it: &[_]| Some(text_commands::delete_lines(text, it));
                this.command(delete, window, cx);
            }))
            .on_action(cx.listener(|this, _: &InsertLineBelow, window, cx| {
                let at = this.state.read(cx).cursor();
                this.command(
                    |text, _| Some(text_commands::line_below(text, at)),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| {
                let up = |text: &str, it: &[_]| text_commands::move_lines(text, &it[0], false);
                this.command(up, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| {
                let down = |text: &str, it: &[_]| text_commands::move_lines(text, &it[0], true);
                this.command(down, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineUp, window, cx| {
                let copy = |text: &str, it: &[_]| {
                    Some(text_commands::duplicate_lines(text, &it[0], false))
                };
                this.command(copy, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineDown, window, cx| {
                let copy =
                    |text: &str, it: &[_]| Some(text_commands::duplicate_lines(text, &it[0], true));
                this.command(copy, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Bold, window, cx| {
                this.wrap(("\\textbf{", "}"), ("*", "*"), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Italic, window, cx| {
                this.wrap(("\\emph{", "}"), ("_", "_"), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Underline, window, cx| {
                this.wrap(("\\underline{", "}"), ("#underline[", "]"), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Formula, window, cx| {
                this.wrap(("$", "$"), ("$", "$"), window, cx);
            }))
            .child(
                Editor::new(&self.state)
                    // Vim has its own ways to change text.
                    .readonly(self.read_only || self.commands_text(cx))
                    .aria_label(self.name.clone())
                    .context_menu(move |menu, _, cx| {
                        let state = menu_state.read(cx);
                        // As they are after the click that opened the menu.
                        let this = this.upgrade();
                        let editable = this.as_ref().and_then(|it| it.read(cx).editable.clone());
                        let found = this.and_then(|it| it.read(cx).mistakes.suggestions.clone());
                        let menu = add_suggestions(menu, found);
                        let menu = menu.menu(tr!("Comment…"), Box::new(AddComment)).separator();
                        let (text, caret) = (state.value(), state.cursor());
                        let label = editable.and_then(|it| it(text.as_ref(), caret, cx));
                        let menu = if let Some(label) = label {
                            menu.menu(label, Box::new(EditIncluded)).separator()
                        } else {
                            menu
                        };
                        default_context_menu(menu, state.context_menu_capabilities())
                    })
                    .bordered(false)
                    .size_full(),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        let state = state.read(cx);
                        let carets: Vec<_> = peers
                            .iter()
                            .filter_map(|peer| {
                                let place = state.range_to_bounds(&(peer.head..peer.head))?;
                                Some((place, peer.color, peer.name.clone()))
                            })
                            .collect();
                        let bounds = state.input_bounds();
                        // The drag may have ended elsewhere.
                        let drop = drop_at.filter(|_| cx.has_active_drag());
                        let drop = drop.and_then(|at| state.range_to_bounds(&(at..at)));
                        let letter = block.and_then(|(range, color)| {
                            Some((state.range_to_bounds(&range)?, color))
                        });
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if let Some((mut place, color)) = letter {
                                // Such as in an empty line.
                                place.size.width = place.size.width.max(place.size.height * 0.4);
                                window.paint_quad(fill(place, color));
                            }
                            if let Some(mut place) = drop {
                                place.size = size(px(2.), place.size.height);
                                window.paint_quad(fill(place, drop_color));
                            }
                            for (mut place, color, name) in carets {
                                place.size = size(px(2.), place.size.height);
                                window.paint_quad(fill(place, color));
                                paint_name(name, place, color, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}

mod mistakes;
mod stops;
#[cfg(test)]
mod tests;
mod vim_keys;
