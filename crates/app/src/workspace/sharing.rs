//! Working on a project together.

use std::path::{Path, PathBuf};

use anyhow::Result;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Div, Entity, Focusable as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputState},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use ream_collab::{Friend, Person, Reach, Role, relay_address};

use super::{
    Workspace, friends, server,
    session_chat::{SessionChat, Talk},
};
use crate::{
    session::{Door, Session, SessionEvent, Stage, color_of, default_folder},
    settings::Settings,
    shared_editor::SharedEditor,
};

/// How the project is shared with others: live, through a folder, or
/// through a server that it goes back to later. At most one of them is
/// in use at a time, as a rule.
#[derive(Default)]
pub(super) struct Sharing {
    /// Live, with others online at the same time.
    pub(super) session: Option<OpenSession>,
    /// Why the last session ended.
    pub(super) problem: Option<SharedString>,
    /// Shared through a folder.
    pub(super) sealed: Option<super::mailbox::Sealed>,
    /// Goes back to a server later.
    pub(super) returning: Option<super::server::Return>,
}

pub(super) struct OpenSession {
    pub session: Entity<Session>,
    pub chat: Entity<SessionChat>,
    pub chat_is_shown: bool,
    /// Whose caret we go along with.
    pub following: Option<u64>,
    _subscriptions: [Subscription; 2],
}

impl Workspace {
    pub(super) fn share_folder(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let folder = self.folder.clone();
        let folder = folder.ok_or_else(|| anyhow::anyhow!(tr!("Open a folder first")))?;
        let open = self
            .tabs
            .documents
            .iter()
            .filter_map(|it| {
                let document = it.document.read(cx);
                let path = document.path()?.to_path_buf();
                Some((path, document.editor.read(cx).document().snapshot()))
            })
            .map(|(path, snapshot)| Ok((path, snapshot?)))
            .collect::<Result<Vec<_>>>()?;
        let main = self.chosen_main_file(cx).cloned();
        let relay = cx.global::<Settings>().relay.clone();
        let reach = if relay.is_empty() {
            Reach::Internet
        } else {
            Reach::Relay(relay_address(&relay)?)
        };
        let mut problem = None;
        let session = cx.new(|cx| {
            let session = Session::share(&folder, main.as_deref(), name, reach, &open, window, cx);
            session.unwrap_or_else(|error| {
                problem = Some(error);
                Session::nowhere()
            })
        });
        match problem {
            Some(error) => Err(error),
            None => {
                self.use_session(session, window, cx);
                Ok(())
            }
        }
    }

    pub(super) fn join_project(
        &mut self,
        door: &Door,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut problem = None;
        let session = cx.new(|cx| {
            let session = Session::join(door, name, default_folder(), window, cx);
            session.unwrap_or_else(|error| {
                problem = Some(error);
                Session::nowhere()
            })
        });
        match problem {
            Some(error) => Err(error),
            None => {
                self.use_session(session, window, cx);
                Ok(())
            }
        }
    }

    pub(super) fn use_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscriptions = [
            cx.observe_in(&session, window, |this, _, window, cx| {
                this.keep_following(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&session, window, Self::on_session_event),
        ];
        // A guest learns where its copy is when the project arrives.
        if let Some(root) = session.read(cx).root().map(Path::to_path_buf) {
            Self::mark_shared(&root, cx);
        }
        let talk = Talk::Session(session.clone());
        let chat = cx.new(|cx| SessionChat::new(talk, window, cx));
        self.sharing.session = Some(OpenSession {
            session,
            chat,
            chat_is_shown: false,
            following: None,
            _subscriptions: subscriptions,
        });
        self.sharing.problem = None;
        // Others can change a shared project, so letting LaTeX run programs
        // in it is asked for again, unless the user keeps it for this one.
        let folder = self.folder.clone();
        Settings::update(cx, |it| it.begin_session(folder.as_deref()));
        if let Some(returning) = &mut self.sharing.returning {
            returning.stop_waiting();
        }
        self.status = "".into();
        self.follow_documents(cx);
        self.schedule_autosaves(cx);
        cx.notify();
    }

    fn on_session_event(
        &mut self,
        session: &Entity<Session>,
        event: &SessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SessionEvent::Arrived { main, is_old } => {
                let Some(root) = session.read(cx).root().map(Path::to_path_buf) else {
                    return;
                };
                Self::mark_shared(&root, cx);
                for open in &self.tabs.documents {
                    let document = &open.document;
                    let is_inside = document
                        .read(cx)
                        .path()
                        .is_some_and(|it| it.starts_with(&root));
                    if is_inside {
                        document.update(cx, |it, cx| it.merge_with_disk(window, cx));
                    }
                }
                let (main, is_old) = (main.clone(), *is_old);
                // New text reaches the documents after this, and must be there
                // before they are compared with the shared ones.
                cx.defer_in(window, move |this, window, cx| {
                    this.remember_server(cx);
                    this.show_joined(root, main, is_old, window, cx);
                });
            }
            SessionEvent::Files => {
                self.scan_folder(cx);
                self.refresh_live_previews(cx);
            }
            SessionEvent::Moved { from, to } => {
                self.follow_rename(from, to, window, cx);
                self.scan_folder(cx);
            }
            SessionEvent::Removed(path) => {
                self.forget_deleted(path, window, cx);
                self.scan_folder(cx);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.status =
                    tr!("Someone deleted {name}. It is in your trash.", name = name).into();
            }
            SessionEvent::Welcomed(peer) => self.send_all_comments(Some(*peer), cx),
            SessionEvent::Comments { from, comments } => {
                self.receive_comments(*from, comments.clone(), cx);
            }
            SessionEvent::Kept(kept) => self.go_to_server(kept, window, cx),
            SessionEvent::MoveTo(invite) => self.move_session(invite.clone(), window, cx),
            SessionEvent::Ended(reason) => {
                self.save_shared(cx);
                self.sharing.session = None;
                self.sharing.problem = Some(reason.clone());
                self.status = reason.clone();
                self.come_back_later(reason, window, cx);
            }
        }
        cx.notify();
    }

    fn show_joined(
        &mut self,
        root: PathBuf,
        main: Option<PathBuf>,
        is_old: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.folder.as_ref() == Some(&root) {
            self.scan_folder(cx);
            self.refresh_live_previews(cx);
        } else {
            self.show_folder(root.clone(), window, cx);
        }
        self.schedule_autosaves(cx);
        if let Some(main) = main {
            self.choose_main_file(Some(main.clone()), window, cx);
            self.open_path(&main, window, cx);
        }
        window.close_all_dialogs(cx);
        if is_old {
            // Those that were written apart.
            self.send_all_comments(None, cx);
        }
        let root = root.display();
        self.status = if is_old {
            tr!(
                "Joined with your copy in {root}. Changes made apart were merged.",
                root = root
            )
        } else {
            format!("Joined. Your copy is in {root}")
        }
        .into();
        cx.notify();
    }

    /// What the others have should be on disk too when a session ends.
    fn save_shared(&mut self, cx: &mut Context<Self>) {
        if self.sharing.session.is_none() {
            return;
        }
        for open in &self.tabs.documents {
            open.document.update(cx, |document, cx| {
                if document.is_dirty()
                    && document.path().is_some()
                    && !document.is_deleted()
                    && !document.conflicts_with_disk(cx)
                {
                    // Otherwise it stays marked as unsaved.
                    document.save(cx).ok();
                }
            });
        }
    }

    /// The session goes on with another host: we join them, with our copy.
    fn move_session(&mut self, invite: String, window: &mut Window, cx: &mut Context<Self>) {
        self.end_session(cx);
        let name = cx.global::<Settings>().name.clone();
        if let Err(error) = self.join_project(&Door::Invite(invite), &name, window, cx) {
            self.status = tr!(
                "Cannot follow the session to its new host: {error}",
                error = crate::problem::explain(&error)
            )
            .into();
        } else {
            self.status = tr!("The session moved to its new host").into();
        }
        cx.notify();
    }

    /// Stops sharing or leaves. Everyone keeps their copy.
    pub(super) fn end_session(&mut self, cx: &mut Context<Self>) {
        self.sharing.returning = None;
        self.save_shared(cx);
        if let Some(open) = self.sharing.session.take() {
            open.session.update(cx, |session, cx| {
                session.end(tr!("The session ended").into(), cx);
            });
            self.status = tr!("The session ended. Everyone keeps their copy.").into();
            cx.notify();
        }
    }

    /// Connects newly opened documents to the session, and lets go of closed
    /// ones.
    pub(super) fn follow_documents(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.sharing.session else {
            return;
        };
        let documents: Vec<(Option<PathBuf>, Entity<SharedEditor>)> = self
            .tabs
            .documents
            .iter()
            .map(|it| {
                let document = it.document.read(cx);
                (
                    document.path().map(Path::to_path_buf),
                    document.editor.clone(),
                )
            })
            .collect();
        let active = documents.get(self.tabs.active).map(|it| it.1.clone());
        let problem = open.session.update(cx, |session, cx| {
            let editors: Vec<_> = documents.iter().map(|it| it.1.clone()).collect();
            session.detach_others(&editors, cx);
            let mut problem = None;
            for (path, editor) in &documents {
                if let Some(path) = path
                    && let Err(error) = session.attach(path, editor, cx)
                {
                    problem = Some(error);
                }
            }
            session.set_active(active.as_ref(), cx);
            problem
        });
        if let Some(error) = problem {
            self.status = tr!(
                "This file is not shared: {error}",
                error = crate::problem::explain(&error)
            )
            .into();
        }
    }

    /// Before a file is opened or after files changed, so that the disk and the
    /// session agree.
    pub(super) fn compare_session_with_disk(&self, cx: &mut Context<Self>) {
        if let Some(open) = &self.sharing.session {
            open.session.update(cx, Session::read_files);
        }
    }

    /// Whether the user takes part in a session and may change nothing.
    pub(super) fn is_viewer(&self, cx: &App) -> bool {
        let session = self.sharing.session.as_ref();
        session.is_some_and(|it| it.session.read(cx).is_viewer())
    }

    /// Goes wherever this person goes, until the user does something else.
    pub(super) fn follow(
        &mut self,
        person: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.sharing.session else {
            return;
        };
        if open.following == person {
            return;
        }
        open.following = person;
        open.session
            .update(cx, |it, cx| it.set_following(person.is_some(), cx));
        self.keep_following(window, cx);
        cx.notify();
    }

    fn keep_following(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.sharing.session else {
            return;
        };
        let Some(person) = open.following else { return };
        let session = open.session.read(cx);
        if !session.people().iter().any(|it| it.id == person) {
            return self.follow(None, window, cx);
        }
        let Some((path, place)) = session.file_of(person) else {
            return;
        };
        let head = place.head.clone();
        if self.active_path(cx).as_ref() != Some(&path) {
            // The user may be writing in the chat.
            let focus = window.focused(cx);
            let editor = self
                .active_document()
                .map(|it| it.read(cx).editor.focus_handle(cx));
            if !self.open_as_text(&path, window, cx) {
                return;
            }
            if let Some(focus) = focus.filter(|it| Some(it) != editor.as_ref()) {
                window.focus(&focus, cx);
            }
        }
        if let Some(document) = self.active_document() {
            let editor = document.read(cx).editor.clone();
            editor.update(cx, |editor, cx| {
                if let Some(offset) = editor.document().offset_of(&head)
                    && editor.caret(cx).0 != offset
                {
                    editor.show_offset(offset, window, cx);
                }
            });
        }
    }

    /// Tells in the status bar who is being followed.
    pub(super) fn render_following(&self, cx: &mut Context<Self>) -> Option<Button> {
        let open = self.sharing.session.as_ref()?;
        let person = open.following?;
        let people = open.session.read(cx).people();
        let name = &people.iter().find(|it| it.id == person)?.name;
        Some(
            Button::new("following")
                .xsmall()
                .label(tr!("Following {name}", name = name))
                .tooltip(tr!(
                    "Stop following. Typing or clicking in the text does so too."
                ))
                .on_click(cx.listener(|this, _, window, cx| this.follow(None, window, cx))),
        )
    }

    /// Shows the file that someone else looks at.
    fn go_to_person(&mut self, person: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.sharing.session else {
            return;
        };
        let session = open.session.read(cx);
        let Some((path, place)) = session.file_of(person) else {
            return;
        };
        let head = place.head.clone();
        if !self.open_as_text(&path, window, cx) {
            return;
        }
        if let Some(document) = self.active_document() {
            let editor = document.read(cx).editor.clone();
            editor.update(cx, |editor, cx| {
                if let Some(offset) = editor.document().offset_of(&head) {
                    editor.go_to_offset(offset, window, cx);
                }
            });
        }
    }

    pub(super) fn open_sharing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity();
        self.sharing.problem = None;
        let panel = cx.new(|cx| SharingPanel::new(workspace, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr!("Work together"))
                .w(px(600.))
                .child(panel.clone())
        });
    }

    /// A circle for each of the others, in the colour of their caret: it
    /// tells which file they are in, and goes there.
    pub(super) fn render_faces(&self, cx: &mut Context<Self>) -> Option<Div> {
        // More would leave no room for the rest of the status bar.
        const MOST: usize = 8;
        let open = self.sharing.session.as_ref()?;
        let session = open.session.read(cx);
        if !matches!(session.stage(), Stage::Live) {
            return None;
        }
        let me = session.me();
        let mut others = session.people().iter().filter(|it| it.id != me).peekable();
        others.peek()?;
        let faces: Vec<_> = others
            .by_ref()
            .take(MOST)
            .map(|person| {
                let id = person.id;
                let about = whereabouts(person, session);
                let circle = div()
                    .size(px(18.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color_of(id))
                    .text_color(gpui_kit::white())
                    .text_xs()
                    .child(initial(&person.name));
                Button::new(("face", id))
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .px_0p5()
                    .rounded_full()
                    .child(circle)
                    .tooltip(about)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to_person(id, window, cx);
                    }))
            })
            .collect();
        let more = others.count();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .children(faces)
                .when(more > 0, |row| row.child(format!("+{more}"))),
        )
    }

    /// Who is here, in the status bar. Someone who waits stands out.
    pub(super) fn render_people(&self, cx: &mut Context<Self>) -> Option<Button> {
        let Some(open) = &self.sharing.session else {
            return self.render_returning(cx);
        };
        let session = open.session.read(cx);
        let button = Button::new("people").xsmall();
        let button = if let Some(person) = session.asking().first() {
            button
                .primary()
                .label(format!("{} wants to join", person.name))
        } else {
            let label = match (session.stage(), session.people()) {
                _ if session.is_handing_over() => tr!("Copying to your server…").to_string(),
                (Stage::Connecting, _) => tr!("Connecting…").to_string(),
                (Stage::Receiving(_), _) => tr!("Receiving the project…").to_string(),
                (Stage::Live, [_]) if session.is_on_server() => {
                    tr!("On the server, nobody else here").to_string()
                }
                (Stage::Live, [_]) => tr!("Shared, nobody else here").to_string(),
                (Stage::Live, people) => {
                    let others = people.iter().filter(|it| it.id != session.me());
                    let names: Vec<_> = others.map(|it| it.name.as_str()).collect();
                    let names = names.join(", ");
                    if session.is_viewer() {
                        tr!("Only viewing, with {names}", names = names)
                    } else {
                        tr!("With {names}", names = names)
                    }
                }
            };
            button.ghost().label(label)
        };
        Some(button.on_click(cx.listener(|this, _, window, cx| this.open_sharing(window, cx))))
    }
}

/// Says which file someone is in, as a path in the project.
pub(super) fn whereabouts(person: &Person, session: &Session) -> SharedString {
    let name = person.name.as_str();
    let Some((path, _)) = session.file_of(person.id) else {
        // They look at something else, or follow someone.
        return tr!("{name} is here", name = name).into();
    };
    let inside = session.root().and_then(|it| path.strip_prefix(it).ok());
    let file = inside.unwrap_or(&path).display();
    tr!(
        "{name} is in {file}. Click to go there.",
        name = name,
        file = file
    )
    .into()
}

/// The first letter of a name, for a small circle.
fn initial(name: &str) -> String {
    let letter = name.chars().find(|it| it.is_alphanumeric());
    letter.map_or_else(|| "?".into(), |it| it.to_uppercase().collect())
}

pub(super) enum Start {
    Share,
    /// Uses the invite in the field.
    Join,
    Friend(Friend),
    /// Copies the open folder to the user's server.
    Keep,
}

/// The contents of the dialog.
pub(super) struct SharingPanel {
    pub(super) workspace: Entity<Workspace>,
    name: Entity<InputState>,
    invite: Entity<InputState>,
    relay: Entity<InputState>,
    shows_relay: bool,
    pub(super) server: server::ServerPart,
    pub(super) problem: SharedString,
    _subscription: Subscription,
}

impl SharingPanel {
    fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Settings { name, relay, .. } = cx.global::<Settings>().clone();
        Self {
            shows_relay: !relay.is_empty(),
            server: server::ServerPart::new(window, cx),
            relay: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("https://relay.example.org")
                    .default_value(relay)
            }),
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr!("Your name, as others see it"))
                    .default_value(name)
            }),
            invite: cx.new(|cx| InputState::new(window, cx).placeholder("ream-…")),
            problem: "".into(),
            _subscription: cx.observe(&workspace, |_, _, cx| cx.notify()),
            workspace,
        }
    }

    pub(super) fn start(&mut self, how: Start, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.problem = tr!("Enter your name first").into();
            return cx.notify();
        }
        if cx.global::<Settings>().name != name {
            Settings::update(cx, |settings| settings.name.clone_from(&name));
        }
        let relay = self.relay.read(cx).value().trim().to_string();
        if matches!(how, Start::Share | Start::Keep) && cx.global::<Settings>().relay != relay {
            Settings::update(cx, |settings| settings.relay = relay);
        }
        let keeps = matches!(how, Start::Keep);
        if let Start::Join = how {
            let invite = self.invite.read(cx).value().to_string();
            if ream_collab::vault::Invitation::is_one(&invite) {
                return self.join_sealed(invite, window, cx);
            }
        }
        let door = match how {
            Start::Share | Start::Keep => None,
            Start::Join => Some(Door::Invite(self.invite.read(cx).value().to_string())),
            Start::Friend(friend) => Some(Door::Friend(friend)),
        };
        let result = self.workspace.update(cx, |workspace, cx| match &door {
            Some(door) => workspace.join_project(door, &name, window, cx),
            None if keeps => workspace.keep_folder(&name, window, cx),
            None => workspace.share_folder(&name, window, cx),
        });
        self.problem = result.err().map_or_else(SharedString::default, |error| {
            tr!(
                "Not possible: {error}",
                error = crate::problem::explain(&error)
            )
            .into()
        });
        cx.notify();
    }

    fn render_start(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workspace = self.workspace.read(cx);
        if workspace.is_sealed() {
            let problem = Some(self.problem.clone()).filter(|it| !it.is_empty());
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(self.render_mailbox(cx))
                .children(
                    problem.map(|problem| {
                        div().text_sm().text_color(cx.theme().danger).child(problem)
                    }),
                )
                .into_any_element();
        }
        let folder = workspace.folder.as_ref().and_then(|it| it.file_name());
        let label = folder.map(|it| tr!("Share “{folder}”", folder = it.to_string_lossy()));
        let muted = cx.theme().muted_foreground;
        let note = |text: String| div().text_sm().text_color(muted).child(text);
        let problem = if self.problem.is_empty() {
            workspace.sharing.problem.clone()
        } else {
            Some(self.problem.clone())
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(Input::new(&self.name))
            .child(note(
                tr!(
                    "Share the open folder. People need your invite and your approval, and get a \
                 copy of all files. You decide who can edit them. Hidden files stay out."
                )
                .into(),
            ))
            .child(match label {
                Some(label) => Button::new("share")
                    .primary()
                    .label(label)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.start(Start::Share, window, cx)),
                    )
                    .into_any_element(),
                None => note(tr!("Open a folder to share it.").into()).into_any_element(),
            })
            .child(if self.shows_relay {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(note(
                        tr!(
                            "Your own iroh relay, for connections that cannot be direct. Leave it \
                         empty to use public ones."
                        )
                        .into(),
                    ))
                    .child(Input::new(&self.relay))
                    .into_any_element()
            } else {
                Button::new("relay")
                    .small()
                    .ghost()
                    .label(tr!("Use your own relay…"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shows_relay = true;
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(note(tr!(
                "Or join someone. The copy goes into {folder}, unless you have one from before.",
                folder = default_folder().display()
            )))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.invite)))
                    .child(Button::new("join").label(tr!("Join")).on_click(
                        cx.listener(|this, _, window, cx| this.start(Start::Join, window, cx)),
                    )),
            )
            .children(self.render_friends(cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(self.render_server(cx))
            .child(div().border_t_1().border_color(cx.theme().border))
            .child(self.render_mailbox(cx))
            .children(
                problem.map(|problem| div().text_sm().text_color(cx.theme().danger).child(problem)),
            )
            .into_any_element()
    }

    fn render_session(
        &self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = session.read(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let is_host = state.is_host();
        let note = |text: String| div().text_sm().text_color(muted).child(text);
        let hint = match (state.stage(), is_host) {
            _ if state.is_handing_over() => {
                tr!("Copying the project to your server. It is yours to use in a moment…").into()
            }
            (Stage::Connecting, true) => tr!("Looking for a way that others can reach you…").into(),
            (Stage::Connecting, false) => tr!("Waiting until the host lets you in…").into(),
            (Stage::Receiving(count), _) => {
                trn!(
                    *count,
                    "Receiving the project: {n} file",
                    "Receiving the project: {n} files"
                )
            }
            (Stage::Live, true) if state.renewed_invites() > 0 => tr!(
                "This is a new invite ({number}), and the one before no longer works. Those already \
                 in stay.",
                number = state.renewed_invites() + 1
            ),
            (Stage::Live, true) => tr!(
                "Send this invite only to people you trust: they can read and change every \
                 file. It works until you stop sharing, and contains the network address of \
                 this computer."
            )
            .into(),
            (Stage::Live, false) if state.is_on_server() => server::describe(state).into(),
            (Stage::Live, false) if state.is_viewer() => {
                tr!("You can look at everything. To change something, ask the host.").into()
            }
            (Stage::Live, false) => {
                tr!("You have a copy of the project and edit it together.").into()
            }
        };
        let invite = state.invite().filter(|_| !state.is_handing_over());
        let invite = invite.cloned().map(|invite| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_family(theme.mono_font_family.clone())
                        .child(invite.clone()),
                )
                .child({
                    let session = session.clone();
                    Button::new("renew-invite")
                        .small()
                        .label(tr!("New invite"))
                        .tooltip(tr!(
                            "The invite you sent stops working. Those already in stay"
                        ))
                        .on_click(move |_, _, cx| {
                            session.update(cx, |session, cx| {
                                if let Err(error) = session.renew_invite(cx) {
                                    eprintln!("ream: no new invite: {error:#}");
                                }
                            });
                        })
                })
                .child(
                    Button::new("copy")
                        .small()
                        .primary()
                        .label(tr!("Copy invite"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(invite.to_string()));
                        }),
                )
        });
        let asking: Vec<_> = state
            .asking()
            .iter()
            .map(|person| {
                type Act = fn(&mut Session, u64, &mut Context<Session>);
                let act = |act: Act| {
                    let (session, id) = (session.clone(), person.id);
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        session.update(cx, |session, cx| act(session, id, cx));
                    }
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(format!("{} wants to join", person.name))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(friends::describe(state.key_of(person.id), cx)),
                            ),
                    )
                    .child(
                        Button::new(("refuse", person.id))
                            .small()
                            .label(tr!("Decline"))
                            .on_click(act(Session::refuse)),
                    )
                    .child(
                        Button::new(("admit-viewer", person.id))
                            .small()
                            .label(tr!("Only to view"))
                            .tooltip(tr!("They see everything and can chat, but change nothing"))
                            .on_click(act(|it, id, cx| it.admit(id, Role::Viewer, cx))),
                    )
                    .child(
                        Button::new(("admit", person.id))
                            .small()
                            .primary()
                            .label(tr!("Let in"))
                            .on_click(act(|it, id, cx| it.admit(id, Role::Editor, cx))),
                    )
            })
            .collect();
        let people: Vec<_> = state
            .people()
            .iter()
            .map(|person| self.render_person(person, session, cx))
            .collect();
        let problem = state.problem().cloned();
        let workspace = self.workspace.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(note(hint))
            .children(invite)
            .children(server::render_invites(state))
            .children(asking)
            .children(people)
            .children(
                problem.map(|problem| div().text_sm().text_color(cx.theme().danger).child(problem)),
            )
            .child(
                Button::new("end")
                    .label(if is_host {
                        tr!("Stop sharing")
                    } else {
                        tr!("Leave")
                    })
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, Workspace::end_session);
                    }),
            )
            .children(self.render_removal(session, cx))
    }

    fn render_person(
        &self,
        person: &Person,
        session: &Entity<Session>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let state = session.read(cx);
        let (id, is_me) = (person.id, person.id == state.me());
        let name = if is_me {
            format!("{} (you)", person.name)
        } else {
            person.name.clone()
        };
        let file = state.file_of(id).and_then(|(path, _)| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some(Button::new(("go", id)).small().ghost().label(name))
        });
        let workspace = self.workspace.clone();
        let file = file.map(|button| {
            button
                .tooltip(tr!("Go there"))
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let workspace = workspace.clone();
                    // Closing gives the focus back first.
                    window.defer(cx, move |window, cx| {
                        workspace.update(cx, |it, cx| it.go_to_person(id, window, cx));
                    });
                })
        });
        let follow = (!is_me).then(|| {
            let workspace = self.workspace.clone();
            Button::new(("follow", id))
                .small()
                .label(tr!("Follow"))
                .tooltip(tr!("Go wherever they go"))
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let workspace = workspace.clone();
                    window.defer(cx, move |window, cx| {
                        workspace.update(cx, |it, cx| it.follow(Some(id), window, cx));
                    });
                })
        });
        let is_viewer = person.role == Role::Viewer;
        let role = (state.is_in_charge() && !is_me).then(|| {
            let session = session.clone();
            let (label, role) = if is_viewer {
                (tr!("Let edit"), Role::Editor)
            } else {
                (tr!("Only view"), Role::Viewer)
            };
            Button::new(("role", id))
                .small()
                .label(label)
                .on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| session.set_role(id, role, cx));
                })
        });
        // The host can leave without ending the session for the others.
        let can_take_over = state.is_host() && !is_me && !is_viewer && !state.is_handing_over();
        let hand_over = can_take_over.then(|| {
            let session = session.clone();
            Button::new(("hand-over", id))
                .small()
                .label(tr!("Hand over"))
                .tooltip(tr!(
                    "They go on as the host, and everyone follows them with their copy"
                ))
                .on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| session.hand_over_to(id, cx));
                })
        });
        let muted = cx.theme().muted_foreground;
        let session = session.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().size_2p5().rounded_full().bg(color_of(id)))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .when(is_viewer, |row| {
                row.child(div().text_sm().text_color(muted).child("views"))
            })
            .children(file)
            .children(friends::add_button(id, &session, cx))
            .children(follow)
            .children(role)
            .children(hand_over)
            .when(state.is_in_charge() && !is_me, |row| {
                row.child(
                    Button::new(("remove", id))
                        .small()
                        .label(tr!("Remove"))
                        .on_click(move |_, _, cx| {
                            session.update(cx, |session, cx| session.remove(id, cx));
                        }),
                )
            })
    }
}

impl Render for SharingPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.workspace.read(cx).sharing.session.as_ref();
        match session.map(|it| it.session.clone()) {
            Some(session) => self.render_session(&session, cx).into_any_element(),
            None => self.render_start(cx).into_any_element(),
        }
    }
}
