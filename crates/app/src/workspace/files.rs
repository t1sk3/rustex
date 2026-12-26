//! Creating, renaming and deleting files in the tree.

use std::{
    cell::RefCell,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{
    App, AppContext as _, Context, ParentElement as _, PromptButton, PromptLevel, SharedString,
    Styled as _, Window,
    component::{
        ActiveTheme as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogClose, DialogFooter},
        input::{Input, InputState},
    },
    div,
};
use ream_project::manage;

use super::Workspace;
use crate::settings::Settings;

/// What to do with a name that the user enters.
#[derive(Clone)]
pub(super) enum Naming {
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
}

impl Workspace {
    pub(super) fn ask_for_name(
        &mut self,
        naming: Naming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, button, name) = match &naming {
            Naming::NewFile(_) => (tr!("New file"), tr!("Create"), String::new()),
            Naming::NewFolder(_) => (tr!("New folder"), tr!("Create"), String::new()),
            Naming::Rename(path) => (tr!("Rename"), tr!("Rename"), name_of(path)),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let problem = Rc::new(RefCell::new(SharedString::default()));
        let this = cx.weak_entity();
        window.open_dialog(cx, {
            let input = input.clone();
            move |dialog, _, cx| {
                let shown = problem.borrow().clone();
                let submit = Rc::new({
                    let (naming, this) = (naming.clone(), this.clone());
                    let (input, problem) = (input.clone(), problem.clone());
                    // Returns whether the dialog is done.
                    move |window: &mut Window, cx: &mut App| {
                        let name = input.read(cx).value();
                        let result =
                            this.update(cx, |this, cx| this.apply_name(&naming, &name, window, cx));
                        let Ok(Err(error)) = result else {
                            return true;
                        };
                        *problem.borrow_mut() = tr!(
                            "Not possible: {error}",
                            error = crate::problem::explain(&error)
                        )
                        .into();
                        window.refresh();
                        false
                    }
                });
                let on_enter = submit.clone();
                dialog
                    .title(title)
                    .child(Input::new(&input))
                    .child(
                        div()
                            .h_5()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(shown),
                    )
                    .footer(
                        DialogFooter::new()
                            .child(DialogClose::new().trigger(|button| button.label(tr!("Cancel"))))
                            .child(
                                Button::new("submit")
                                    .flex_1()
                                    .primary()
                                    .label(button)
                                    .on_click(move |_, window, cx| {
                                        if submit(window, cx) {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    )
                    .on_ok(move |_, window, cx| on_enter(window, cx))
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn apply_name(
        &mut self,
        naming: &Naming,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        if self.is_viewer(cx) {
            return Err(io::Error::other(tr!("you can only view this project")));
        }
        match naming {
            Naming::NewFile(folder) => {
                let path = manage::create_file(folder, name)?;
                self.open_path(&path, window, cx);
            }
            Naming::NewFolder(folder) => {
                manage::create_folder(folder, name)?;
            }
            Naming::Rename(path) => {
                let new = manage::rename(path, name)?;
                if let Some(open) = &self.sharing.session {
                    open.session
                        .update(cx, |session, _| session.moved(path, &new));
                }
                self.follow_rename(path, &new, window, cx);
            }
        }
        self.scan_folder(cx);
        cx.notify();
        Ok(())
    }

    /// Moves a file or folder that was dragged in the tree into `folder`.
    pub(super) fn move_into_folder(
        &mut self,
        path: &Path,
        folder: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if path.parent() == Some(folder) || path == folder {
            return;
        }
        let result = if self.is_viewer(cx) {
            Err(io::Error::other(tr!("you can only view this project")))
        } else {
            manage::move_into(folder, path)
        };
        match result {
            Ok(new) => {
                if let Some(open) = &self.sharing.session {
                    open.session
                        .update(cx, |session, _| session.moved(path, &new));
                }
                self.follow_rename(path, &new, window, cx);
                self.status = tr!(
                    "Moved {name} to {folder}",
                    name = name_of(path),
                    folder = name_of(folder)
                )
                .into();
            }
            Err(error) => {
                self.status = tr!(
                    "Cannot move {name} there: {error}",
                    name = name_of(path),
                    error = crate::problem::explain(&error)
                )
                .into();
            }
        }
        self.scan_folder(cx);
        cx.notify();
    }

    /// Open documents and the chosen main file keep working after a rename of
    /// themselves or of a folder above them.
    pub(super) fn follow_rename(
        &mut self,
        old: &Path,
        new: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = |path: &Path| -> Option<PathBuf> {
            let rest = path.strip_prefix(old).ok()?;
            // Joining an empty path would add a slash.
            Some(if rest.as_os_str().is_empty() {
                new.to_path_buf()
            } else {
                new.join(rest)
            })
        };
        self.rename_viewed(moved, cx);
        let documents: Vec<_> = self
            .tabs
            .documents
            .iter()
            .map(|it| it.document.clone())
            .collect();
        for document in documents {
            let Some(path) = document.read(cx).path().map(Path::to_path_buf) else {
                continue;
            };
            if let Some(new) = moved(&path) {
                for server in self.servers.values().flatten() {
                    server.close(&path);
                }
                document.update(cx, |document, cx| document.moved_to(new, cx));
                self.attach_language_server(&document, cx);
            }
        }
        if let Some(main) = self.chosen_main_file(cx).and_then(|main| moved(main)) {
            self.choose_main_file(Some(main), window, cx);
        } else {
            self.reactivate(self.tabs.active, window, cx);
        }
        self.rename_comments(old, new);
        self.refresh_live_previews(cx);
    }

    pub(super) fn delete(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_viewer(cx) {
            self.status = tr!("You can only view this project").into();
            return cx.notify();
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Move {path} to the trash?", path = name_of(&path)),
            None,
            &[
                PromptButton::new(tr!("Move to trash")),
                PromptButton::cancel(tr!("Cancel")),
            ],
            cx,
        );
        let had_created = !super::unneeded::created_files(&path).is_empty();
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let target = path.clone();
            let result = cx
                .background_spawn(async move { manage::move_to_trash(&target) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        if let Some(open) = &this.sharing.session {
                            open.session.update(cx, |session, _| session.removed(&path));
                        }
                        this.forget_deleted(&path, window, cx);
                        if had_created {
                            this.offer_unneeded_anywhere(window, cx);
                        }
                    }
                    Err(error) => {
                        this.status = tr!(
                            "Could not move {path} to the trash: {error}",
                            path = name_of(&path),
                            error = crate::problem::explain(&error)
                        )
                        .into();
                    }
                }
                this.scan_folder(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Closes deleted documents, except those with changes: when the user
    /// saves them, that creates the file again.
    pub(super) fn forget_deleted(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_gone = |document: &crate::document::Document| {
            !document.is_dirty() && document.path().is_some_and(|it| it.starts_with(path))
        };
        let active = self.active_document().cloned();
        for open in &self.tabs.documents {
            open.document.update(cx, |document, _| {
                if document.path().is_some_and(|it| it.starts_with(path)) {
                    document.mark_deleted();
                }
            });
            let document = open.document.read(cx);
            if let (true, Some(path)) = (is_gone(document), document.path()) {
                for server in self.servers.values().flatten() {
                    server.close(path);
                }
            }
        }
        self.tabs
            .documents
            .retain(|it| !is_gone(it.document.read(cx)));
        if self
            .chosen_main_file(cx)
            .is_some_and(|main| main.starts_with(path))
            && let Some(folder) = self.folder.clone()
        {
            Settings::update(cx, |settings| {
                settings.main_files.remove(&folder);
            });
        }
        let active = self
            .tabs
            .documents
            .iter()
            .position(|it| Some(&it.document) == active.as_ref())
            .unwrap_or_else(|| {
                self.tabs
                    .active
                    .min(self.tabs.documents.len().saturating_sub(1))
            });
        self.reactivate(active, window, cx);
        self.close_deleted_viewers(path, window, cx);
        self.refresh_live_previews(cx);
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
