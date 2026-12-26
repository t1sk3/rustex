use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::access::Reachable as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Decorations, Entity, ExternalPaths, FocusHandle,
    Focusable as _, Global, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, PathPromptOptions, PromptButton, PromptLevel, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    assets::IconName,
    base::actions::Confirm,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, TitleBar,
        button::{Button, ButtonVariants as _},
        list::ListItem,
        live_region::LiveRegion,
        menu::{AppMenuBar, PopupMenuItem},
        resizable::{h_resizable, resizable_panel, v_resizable},
        tab::{Tab, TabBar},
        tooltip::Tooltip,
        tree::{TreeEntry, TreeItem, TreeState, tree},
    },
    div, hsla,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use panes::{Pane, Panes};
use ream_language::{Builtin, Server, structure};
use ream_project::{Entry, TextFile, Unsaved, scan};
use ream_toolchain::{
    Tool, Versions,
    self_update::{self, Installation, Then},
    updates,
};
use ream_typeset::{
    Place, Problem,
    latex::{Trust, missing_file, needs_biber, root_comment},
    missing_font, pictures,
};

use crate::{
    chats::Chats,
    document::Document,
    language_server::{self, LanguageFeatures, Offered},
    languages::language_of,
    logo::{Mood, logo, turning_logo},
    menus::{MenuState, set_menus},
    player::Mode,
    preview::{OpenSource, Preview, can_compile},
    settings::{
        Appearance, NewDocuments, Settings, apply_appearance, set_appearance, toggle_appearance,
    },
    shared_editor::{Changed, DraggedFile, Dropped, Followed, Located, PastedPicture, Pointed},
    spelling::{self, Dictionary, Spelling},
    tools::{self, Tools, ToolsChanged},
    viewer::Kind,
};

mod agent;
pub use agent::ChatFocus;
mod comment_popup;
mod comments;
mod files;
mod fonts_offer;
mod friends;
mod git_panel;
mod go_to;
mod history;
mod import;
mod insert_code;
mod insert_files;
mod library;
mod mailbox;
mod main_files;
mod new_project;
mod outline;
mod panes;
mod picker;
mod preferences;
mod previews;
mod printing;
pub mod recent;
mod rename;
mod watch;
pub use mailbox::SealedProject;
mod created;
mod diagram_creator;
mod editable;
mod equation_creator;
mod figure_creator;
mod new_source;
pub use created::{InsertCreated, KEY_CONTEXT as CREATOR_CONTEXT};
pub use diagram_creator::{
    Deselect, Duplicate, EditText, KEY_CONTEXT as DIAGRAM_CONTEXT, NextShape, NudgeDown, NudgeLeft,
    NudgeRight, NudgeUp, PreviousShape, RedoChange, RemoveSelected, UndoChange,
};
pub use editable::Editable;
pub use equation_creator::{KEY_CONTEXT as EQUATION_CONTEXT, NextPlace};
mod listing_creator;
mod page_creator;
mod plot_creator;
mod server;
mod session_chat;
mod sharing;
mod slide_creator;
mod start;
mod table_creator;
mod unneeded;
mod viewers;

use comments::ProjectComments;
use files::Naming;
use fonts_offer::FontDownloads;
use git_panel::GitPanel;
use outline::Outline;
use viewers::Viewers;

gpui_kit::actions!(
    ream,
    [
        Save,
        OpenFile,
        OpenFolder,
        ExportPdf,
        Print,
        ExportPng,
        ExportSvg,
        ToggleGit,
        NextPart,
        PreviousPart,
        ShowCommands,
        ShowSettings,
        ShowInPreview,
        CloseTab,
        SaveAndClose,
        Quit,
        ToggleAppearance,
        ToggleChat,
        ZoomIn,
        ZoomOut,
        FitPreview,
        NewDocument,
        NewTypstDocument,
        NewLatexDocument,
        NewFromTemplate,
        SaveAs,
        ToggleAutosave,
        ToggleLog,
        FollowSystem,
        LightMode,
        DarkMode,
        ToggleDimPages,
        BuildNow,
        ShowPrograms,
        ShowVersions,
        ShowPackages,
        ShowFonts,
        ShowAgents,
        ShowSharing,
        ShowHistory,
        ShowGuide,
        ReportProblem,
        ExportBackup,
        ToggleSessionChat,
        ToggleComments,
        AddComment,
        EditIncluded,
        GoToLine,
        GoToHeading,
        InsertCitation,
        NewSource,
        InsertReference,
        ToggleOutline,
        InsertSymbol,
        InsertTable,
        InsertDiagram,
        InsertPlot,
        InsertFigure,
        InsertListing,
        InsertSlides,
        Present,
        Rehearse,
        DesignPages,
        InsertEquation,
        Rename,
        NextMistake,
        ShowSpelling,
        Format,
        CiteFromZotero,
        ImportSources,
        NextTab,
        PreviousTab,
        NextProblem,
        PreviousProblem
    ]
);

const WELCOME: &str =
    "= Welcome to Ream\n\nEdit this text and watch the page change: $e^(i pi) + 1 = 0$\n";

/// The open documents, in the order of their tabs, and the one shown.
#[derive(Default)]
struct Tabs {
    documents: Vec<OpenDocument>,
    active: usize,
}

struct OpenDocument {
    document: Entity<Document>,
    autosave: Task<()>,
    _subscriptions: [Subscription; 7],
}

/// The window: a project folder, open documents and the preview.
pub struct Workspace {
    folder: Option<PathBuf>,
    /// For the start page.
    recent: Vec<PathBuf>,
    start: start::StartPage,
    /// Of each preview, after its last build.
    page_counts: HashMap<gpui_kit::EntityId, usize>,
    /// What the project in the folder asks for.
    versions: Versions,
    files: Entity<TreeState>,
    outline: Entity<Outline>,
    /// Of files that others include.
    main_files: main_files::MainFiles,
    tabs: Tabs,
    viewers: Viewers,
    /// Downloads of fonts by name, and why they failed.
    fonts: FontDownloads,
    previews: previews::Previews,
    /// By language and the folder they look after. `None` if not available.
    servers: HashMap<(&'static str, PathBuf), Option<Arc<Server>>>,
    /// Kept while hidden, so that an agent can go on working.
    chats: Option<Entity<Chats>>,
    chat_is_shown: bool,
    git: Option<Entity<GitPanel>>,
    /// How the project is shared with others.
    sharing: sharing::Sharing,
    comments: ProjectComments,
    title: SharedString,
    status: SharedString,
    /// What was copied into the project while saving a creator's file.
    copied: Option<SharedString>,
    /// Tries again to follow a spreadsheet that could not be read.
    follow_later: Option<Task<()>>,
    /// What the caret is on that a creator can edit again.
    here: editable::HereCache,
    show_log: bool,
    menu_bar: Entity<AppMenuBar>,
    /// What the menus show.
    menu_state: Option<MenuState>,
    /// How many documents a crash left unsaved, until the next save.
    restored: Option<usize>,
    /// What ended Ream last time, to offer to report.
    pub crash: Option<crate::crash::Report>,
    /// A newer Ream that is out.
    newer: Option<ream_toolchain::updates::Newer>,
    /// How far updating to it is.
    updating: Option<Updating>,
    /// Ream can put the newer version in place itself.
    updates_itself: bool,
    scanning: Task<()>,
    /// Changes other programs make in the folder.
    watch: Option<watch::Watch>,
    /// A question about unsaved changes is on screen.
    asking: bool,
    /// Has the focus when nothing else does, because shortcuts need one.
    focus: FocusHandle,
    panes: Panes,
    _subscriptions: [Subscription; 6],
}

/// What to open first.
pub enum Start {
    Welcome,
    File(PathBuf),
    Folder(PathBuf),
}

impl Workspace {
    /// `unsaved` is what a crash left behind.
    pub fn new(
        start: Start,
        unsaved: Vec<(u64, Unsaved)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        apply_appearance(window, cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        let tools = Tools::shared(cx);
        let subscriptions = [
            cx.observe_window_appearance(window, |_, window, cx| apply_appearance(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.look_for_outside_changes(window, cx);
                    this.sync_sealed(cx);
                }
            }),
            cx.observe(&tools, |_, _, cx| cx.notify()),
            cx.observe(&Spelling::shared(cx), |this, _, cx| {
                this.refresh_outline(cx);
                cx.notify();
            }),
            cx.subscribe(&tools, |this, _, _: &ToolsChanged, cx| {
                this.use_changed_tools(cx);
            }),
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            folder: None,
            recent: recent::existing(cx),
            start: start::StartPage::default(),
            page_counts: HashMap::new(),
            versions: Versions::default(),
            files: cx.new(|cx| TreeState::new(cx)),
            outline: Outline::new(cx),
            main_files: main_files::MainFiles::default(),
            tabs: Tabs::default(),
            viewers: Viewers::default(),
            fonts: FontDownloads::default(),
            previews: previews::Previews::default(),
            servers: HashMap::new(),
            chats: None,
            chat_is_shown: false,
            git: None,
            sharing: sharing::Sharing::default(),
            comments: ProjectComments::default(),
            title: "".into(),
            status: "".into(),
            copied: None,
            follow_later: None,
            here: None,
            show_log: false,
            menu_bar: AppMenuBar::new(cx),
            menu_state: None,
            restored: None,
            crash: None,
            newer: None,
            updating: None,
            updates_itself: false,
            scanning: Task::ready(()),
            watch: None,
            asking: false,
            focus,
            panes: Panes::new(cx),
            _subscriptions: subscriptions,
        };
        if let Start::Folder(folder) = &start {
            this.open_folder(folder.clone(), window, cx);
        }
        let restored = unsaved.len();
        for (id, unsaved) in unsaved {
            let document = cx.new(|cx| Document::restore(id, unsaved, window, cx));
            this.add(document, window, cx);
        }
        if let Start::File(path) = start {
            this.open_path(&path, window, cx);
        }
        if restored > 0 {
            this.restored = Some(restored);
        }
        this
    }

    /// The document that is shown. A viewer may cover it.
    fn active_document(&self) -> Option<&Entity<Document>> {
        if self.shown_viewer().is_some() {
            return None;
        }
        Some(&self.tabs.documents.get(self.tabs.active)?.document)
    }

    fn add(&mut self, document: Entity<Document>, window: &mut Window, cx: &mut Context<Self>) {
        let editor = document.read(cx).editor.clone();
        let subscriptions = [
            cx.observe(&document, |this, document, cx| {
                this.keep_comment_places(&document, cx);
                cx.notify();
            }),
            cx.subscribe_in(&document, window, |this, document, _: &Changed, _, cx| {
                // The include line of a creator's file, after copying.
                this.status = this.copied.take().unwrap_or_default();
                this.refresh_preview_of(document, false, cx);
                this.schedule_autosave(document, cx);
                this.refresh_outline(cx);
            }),
            cx.subscribe_in(&editor, window, {
                let document = document.downgrade();
                move |this, _, PastedPicture(image), window, cx| {
                    if let Some(document) = document.upgrade() {
                        this.insert_picture(&document, image, window, cx);
                    }
                }
            }),
            cx.subscribe_in(&editor, window, {
                let document = document.downgrade();
                move |this, _, dropped: &Dropped, window, cx| {
                    if let Some(document) = document.upgrade() {
                        this.insert_files(&document, dropped.0.clone(), window, cx);
                    }
                }
            }),
            cx.subscribe_in(&editor, window, {
                let document = document.downgrade();
                move |this, _, Followed(line), window, cx| {
                    if let Some(document) = document.upgrade() {
                        this.follow_include(&document, line, window, cx);
                    }
                }
            }),
            cx.subscribe(&editor, {
                let document = document.downgrade();
                move |this, _, &Located(offset, line), cx| {
                    if let Some(document) = document.upgrade() {
                        this.show_place_in_preview(&document, (offset, line), cx);
                    }
                }
            }),
            cx.subscribe(&editor, |this, _, pointed: &Pointed, cx| {
                this.on_pointed(pointed, cx);
            }),
        ];
        if document.read(cx).path().is_none() {
            let taken: Vec<_> = self
                .tabs
                .documents
                .iter()
                .map(|it| it.document.read(cx))
                .filter(|it| it.path().is_none())
                .map(|it| it.number)
                .collect();
            let free = (1..).find(|it| !taken.contains(it)).unwrap_or(1);
            document.update(cx, |document, _| document.number = free);
        }
        self.attach_language_server(&document, cx);
        self.mark_comments(&document, cx);
        editable::attach(&cx.entity(), &document, cx);
        self.tabs.documents.push(OpenDocument {
            document,
            autosave: Task::ready(()),
            _subscriptions: subscriptions,
        });
        self.activate(self.tabs.documents.len() - 1, window, cx);
    }

    fn attach_language_server(&mut self, document: &Entity<Document>, cx: &mut Context<Self>) {
        let Some(file) = document.read(cx).path().map(Path::to_path_buf) else {
            return;
        };
        let language = language_of(&file);
        let project = self.folder.clone().filter(|it| file.starts_with(it));
        let features = (language != "text").then(|| LanguageFeatures {
            server: self.server_for(language, &file, cx),
            builtin: Builtin {
                project,
                file,
                language,
            },
            offered: Offered::default(),
        });
        let editor = document.read(cx).editor.clone();
        editor.update(cx, |editor, cx| editor.set_language_features(features, cx));
    }

    fn attach_language_servers(&mut self, cx: &mut Context<Self>) {
        let documents: Vec<_> = self
            .tabs
            .documents
            .iter()
            .map(|it| it.document.clone())
            .collect();
        for document in documents {
            self.attach_language_server(&document, cx);
        }
    }

    /// Returns whether the project asks for other versions than before.
    fn read_versions(&mut self) -> bool {
        let versions = match self.folder.as_deref().map(Versions::read) {
            Some(Ok(versions)) => versions,
            Some(Err(error)) => {
                self.status =
                    tr!("Problem {error}", error = crate::problem::explain(&error)).into();
                // Perhaps it is only half written.
                return false;
            }
            None => Versions::default(),
        };
        let has_changed = versions != self.versions;
        self.versions = versions;
        has_changed
    }

    fn use_versions(&mut self, cx: &mut Context<Self>) {
        if !self.read_versions() {
            return;
        }
        for preview in self.previews.all() {
            let versions = &self.versions;
            preview.update(cx, |it, _| it.use_versions(versions));
        }
        self.servers.clear();
        self.attach_language_servers(cx);
        self.refresh_previews(true, |_| true, cx);
        // The file with the versions may be new, also for others in a session.
        self.scan_folder(cx);
    }

    fn use_changed_tools(&mut self, cx: &mut Context<Self>) {
        self.use_versions(cx);
        self.servers.clear();
        self.attach_language_servers(cx);
        // Perhaps the missing compiler or package is there now.
        let has_failed =
            |it: &Preview| it.pdf.is_none() || it.problems.iter().any(|it| it.is_error);
        self.refresh_previews(true, has_failed, cx);
    }

    /// Offers the version of a tool that the project asks for.
    fn render_version_offer(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let path = self.active_document()?.read(cx).path()?;
        let wanted = match language_of(path) {
            "typst" => [Tool::Typst, Tool::Tinymist],
            "latex" | "bibtex" => [Tool::Tectonic, Tool::Texlab],
            _ => return None,
        };
        let tools = Tools::shared(cx);
        let (tool, version) = wanted.into_iter().find_map(|tool| {
            let version = self.versions.get(tool)?;
            let is_missing = tools.read(cx).version(tool, version).is_err();
            is_missing.then(|| (tool, version.clone()))
        })?;
        let is_busy = tools.read(cx).is_downloading(tool);
        let problem = tools.read(cx).problem(tool);
        let label = if is_busy {
            tr!(
                "Downloading {program} {version}…",
                program = tool.name(),
                version = version
            )
        } else {
            tr!(
                "Get {program} {version}",
                program = tool.name(),
                version = version
            )
        };
        let button = Button::new("get-version")
            .primary()
            .xsmall()
            .label(label)
            .disabled(is_busy)
            .tooltip(tr!("This project asks for this version"))
            .on_click(move |_, _, cx| {
                tools.update(cx, |tools, cx| {
                    tools.install_version(tool, version.clone(), cx);
                });
            });
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(problem)
                .child(button),
        )
    }

    /// Offers Tectonic to people who open a LaTeX file without having LaTeX.
    fn render_latex_offer(&self, cx: &App) -> Option<Button> {
        let path = self.active_document()?.read(cx).path()?;
        let tools = Tools::shared(cx);
        let tools = tools.read(cx);
        if language_of(path) != "latex"
            || self.versions.get(Tool::Tectonic).is_some()
            || tools.latex_engine(&self.versions).is_ok()
        {
            return None;
        }
        let label = if tools.is_downloading(Tool::Tectonic) {
            tr!("Downloading Tectonic…")
        } else {
            tr!("Get LaTeX…")
        };
        Some(
            Button::new("get-latex")
                .primary()
                .xsmall()
                .label(label)
                .on_click(|_, window, cx| tools::open_dialog(window, cx)),
        )
    }

    /// Offers the language server, without which there is less completion.
    fn render_server_offer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let path = self.active_document()?.read(cx).path()?;
        let tool = match language_of(path) {
            "typst" => Tool::Tinymist,
            "latex" | "bibtex" => Tool::Texlab,
            _ => return None,
        };
        tool.recommended()?;
        let tools = Tools::shared(cx);
        if cx.global::<Settings>().no_server_offer
            || tools.read(cx).path(tool).is_some()
            // Then that one is offered.
            || self.versions.get(tool).is_some()
            || self.render_latex_offer(cx).is_some()
        {
            return None;
        }
        let is_busy = tools.read(cx).is_downloading(tool);
        let problem = tools.read(cx).problem(tool);
        let label = if is_busy {
            tr!("Downloading {program}…", program = tool.name())
        } else {
            tr!("Get better suggestions").to_string()
        };
        let get = Button::new("get-server")
            .ghost()
            .xsmall()
            .label(label)
            .disabled(is_busy)
            .tooltip(tr!(
                "Downloads {program}, which knows more commands and explains them",
                program = tool.name()
            ))
            .on_click(move |_, _, cx| tools.update(cx, |tools, cx| tools.install(tool, cx)));
        let hide = Button::new("no-server")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .tooltip(tr!("Do not offer this again. It stays available in Tools"))
            .on_click(cx.listener(|_, _, _, cx| {
                Settings::update(cx, |it| it.no_server_offer = true);
                cx.notify();
            }));
        let row = div().flex().items_center().children(problem).child(get);
        Some(row.when(!is_busy, |row| row.child(hide)))
    }

    /// Asks GitHub in the background whether a newer Ream is out.
    pub fn look_for_updates(&mut self, cx: &mut Context<Self>) {
        let settings = cx.global::<Settings>();
        let program = std::env::current_exe().unwrap_or_default();
        if settings.no_updates {
            return;
        }
        // Ream's own Node, which runs agents, follows its security releases,
        // also where a package manager updates Ream.
        Tools::shared(cx).update(cx, |tools, cx| tools.follow_node(cx));
        let settings = cx.global::<Settings>();
        if updates::is_updated_by_system(&program) {
            return;
        }
        let skipped = settings.skipped_version.clone();
        self.updates_itself = Installation::current().updates_itself();
        let asking = cx.background_spawn(async { updates::newer_than(env!("CARGO_PKG_VERSION")) });
        cx.spawn(async move |this, cx| {
            // Not worth bothering anyone about when offline.
            let Ok(Some(newer)) = asking.await else {
                return;
            };
            if newer.version.to_string() == skipped {
                return;
            }
            this.update(cx, |this, cx| {
                this.newer = Some(newer);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Not this version, not now nor later.
    fn skip_update(&mut self, cx: &mut Context<Self>) {
        if let Some(newer) = self.newer.take() {
            Settings::update(cx, |it| it.skipped_version = newer.version.to_string());
        }
        cx.notify();
    }

    /// Downloads the newer Ream, checks its signature and puts it in place.
    fn update_ream(&mut self, cx: &mut Context<Self>) {
        let Some(newer) = self.newer.clone() else {
            return;
        };
        self.updating = Some(Updating::Downloading);
        cx.notify();
        let installing = cx.background_spawn(async move {
            let installation = Installation::current();
            let checked = self_update::download(&newer, &installation)?;
            self_update::install(checked)
        });
        cx.spawn(async move |this, cx| {
            let result = installing.await;
            this.update(cx, |this, cx| {
                this.updating = Some(match result {
                    Ok(then) => {
                        cx.set_global(RestartWith(Mutex::new(Some(then))));
                        Updating::Ready
                    }
                    Err(error) => Updating::Failed(format!("{error:#}").into()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_update_offer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let newer = self.newer.as_ref()?;
        let page = newer.page.clone();
        let version = &newer.version;
        let open = Button::new("newer-ream")
            .ghost()
            .xsmall()
            .label(tr!("Ream {version} is out", version = version))
            .tooltip(tr!(
                "Opens its page, with what changed and the files to download"
            ))
            .on_click(move |_, _, cx| cx.open_url(&page));
        let hide = Button::new("not-newer-ream")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .tooltip(tr!("Not this version"))
            .on_click(cx.listener(|this, _, _, cx| this.skip_update(cx)));
        let update = match &self.updating {
            None if self.updates_itself => Some(
                Button::new("update-ream")
                    .ghost()
                    .xsmall()
                    .label(tr!("Update and Restart"))
                    .tooltip(tr!(
                        "Downloads it, checks that it was signed by Ream, and puts it in place"
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.update_ream(cx)))
                    .into_any_element(),
            ),
            None => None,
            Some(Updating::Downloading) => Some(
                div()
                    .text_xs()
                    .child(tr!("Downloading…"))
                    .into_any_element(),
            ),
            Some(Updating::Ready) => Some(
                Button::new("restart-ream")
                    .ghost()
                    .xsmall()
                    .label(tr!("Restart Now"))
                    .tooltip(tr!("The new version starts when Ream quits"))
                    .on_click(|_, _, cx| quit_all(cx))
                    .into_any_element(),
            ),
            Some(Updating::Failed(error)) => Some(
                div()
                    .text_xs()
                    .child(tr!("Not updated: {error}", error = error))
                    .into_any_element(),
            ),
        };
        let is_busy = self.updating.is_some();
        Some(
            div()
                .flex()
                .items_center()
                .child(open)
                .children(update)
                .when(!is_busy, |it| it.child(hide)),
        )
    }

    fn render_crash_offer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let url = self.crash.as_ref()?.issue_url();
        let report = Button::new("report-crash")
            .ghost()
            .xsmall()
            .label(tr!("Ream ran into an error last time. Report it…"))
            .tooltip(tr!(
                "Opens a new issue on GitHub with the report, for you to read over and send"
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.open_url(&url);
                if let Some(report) = this.crash.take() {
                    report.looked_at();
                }
                cx.notify();
            }));
        let hide = Button::new("no-crash-report")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .tooltip(tr!("Do not report it"))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(report) = this.crash.take() {
                    report.looked_at();
                }
                cx.notify();
            }));
        Some(div().flex().items_center().child(report).child(hide))
    }

    fn render_dictionary_offer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let document = self.active_document()?.read(cx);
        if !matches!(language_of(&document.place()), "latex" | "typst") {
            return None;
        }
        if cx.global::<Settings>().no_spelling {
            return None;
        }
        let language = spelling::language_of(self.outline.read(cx).stated, cx)?;
        let shared = Spelling::shared(cx);
        let (problem, is_busy) = match shared.read(cx).state(language) {
            Dictionary::Missing(problem) => (problem, false),
            Dictionary::Downloading => (None, true),
            Dictionary::Loading | Dictionary::Ready(_) => return None,
        };
        let label = if is_busy {
            tr!("Downloading the dictionary…").to_string()
        } else {
            tr!(
                "Check spelling in {name}",
                name = ream_i18n::text(language.name)
            )
        };
        let get = Button::new("get-dictionary")
            .ghost()
            .xsmall()
            .label(label)
            .disabled(is_busy)
            .tooltip(tr!(
                "Downloads a dictionary. Choose another language with Spelling in Tools"
            ))
            .on_click(move |_, _, cx| shared.update(cx, |it, cx| it.install(language, cx)));
        let hide = Button::new("no-dictionary")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .tooltip(tr!("Do not check spelling. It stays available in Tools"))
            .on_click(cx.listener(|_, _, _, cx| {
                Settings::update(cx, |it| it.no_spelling = true);
                cx.notify();
            }));
        let row = div().flex().items_center().children(problem).child(get);
        Some(row.when(!is_busy, |row| row.child(hide)))
    }

    /// For `:wq`
    fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.active_document().cloned() else {
            return;
        };
        let saving = self.save(document.clone(), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            saving.await;
            this.update_in(cx, |this, window, cx| {
                let index = this
                    .tabs
                    .documents
                    .iter()
                    .position(|it| it.document == document);
                // It stays open if saving did not work.
                if let Some(index) = index.filter(|_| !document.read(cx).is_dirty()) {
                    this.close_tab(index, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The mode of Vim, and what is typed for it.
    fn render_vim(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let document = self
            .active_document()
            .filter(|_| self.shown_viewer().is_none())?;
        let status = document.read(cx).editor.read(cx).vim_status(cx)?;
        Some(
            LiveRegion::new("vim", status)
                .flex_none()
                .font_family(cx.theme().mono_font_family.clone()),
        )
    }

    fn render_count(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let document = self.active_document()?.read(cx);
        if !matches!(language_of(&document.place()), "latex" | "typst") {
            return None;
        }
        let outline = self.outline.read(cx);
        let (all, here) = (outline.count, outline.count_here);
        let label = outline::describe(outline.count_selected, all);
        let characters = ream_i18n::number(all.characters as u64);
        let mut about = trn!(
            all.characters,
            "{characters} character without spaces.",
            "{characters} characters without spaces.",
            characters = characters
        );
        if here != all {
            let here = outline::describe(None, here);
            about = tr!("{about} In this file: {here}.", about = about, here = here);
        }
        about = tr!(
            "{about} Formulas, code and comments do not count.",
            about = about
        );
        Some(
            div()
                .id("word-count")
                .role(Role::Label)
                .aria_label(format!("{label}. {about}"))
                .flex_none()
                .child(label)
                .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx)),
        )
    }

    fn server_for(&mut self, language: &'static str, file: &Path, cx: &App) -> Option<Arc<Server>> {
        // One server does both.
        let key = if language == "bibtex" {
            "latex"
        } else {
            language
        };
        let parent = file.parent()?;
        let root = self.folder.as_deref().filter(|it| file.starts_with(it));
        let root = root.unwrap_or(parent);
        let known = self.servers.get(&(key, root.to_path_buf()));
        if let Some(server) = known
            && server.as_ref().is_none_or(|it| it.is_running())
        {
            return server.clone();
        }
        let server = match language_server::start(key, root, &self.versions, cx)? {
            Ok(server) => Some(Arc::new(server)),
            Err(error) => {
                self.status = tr!(
                    "No completion: {error}",
                    error = crate::problem::explain(&error)
                )
                .into();
                None
            }
        };
        self.servers
            .insert((key, root.to_path_buf()), server.clone());
        server
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.active = index;
        self.refresh_outline(cx);
        self.hide_viewer();
        if let Some(document) = self.active_document().cloned() {
            self.ensure_preview_of(&document, window, cx);
            // The document may have been opened after the last build.
            if let Some(preview) = self.preview_of(&document, cx) {
                self.mark_problems(&preview, cx);
            }
            window.focus(&document.read(cx).editor.focus_handle(cx), cx);
        } else {
            window.focus(&self.focus, cx);
        }
        self.drop_unused_previews(cx);
        self.follow_documents(cx);
        cx.notify();
    }

    /// Returns whether the file is open now.
    /// A file or folder that the system asks to open.
    pub fn open_given(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if path.is_dir() {
            self.change_folder(path.to_path_buf(), window, cx, |_, _, _| {});
        } else {
            self.open_path(path, window, cx);
        }
        window.activate_window();
    }

    fn open_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let path = path.canonicalize().unwrap_or(path.to_path_buf());
        let mut documents = self.tabs.documents.iter();
        let is_open = documents.any(|it| it.document.read(cx).path() == Some(&path));
        // Tables that are still empty have nothing to show.
        let has_content = || std::fs::metadata(&path).is_ok_and(|it| it.is_file() && it.len() > 0);
        if !is_open && Kind::of(&path).is_shown() && has_content() {
            self.open_viewer(path, window, cx);
            return true;
        }
        self.open_as_text(&path, window, cx)
    }

    /// Opens it in the editor if it is text.
    fn open_as_text(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let open = self
            .tabs
            .documents
            .iter()
            .position(|it| it.document.read(cx).path() == Some(&path));
        if let Some(index) = open {
            self.activate(index, window, cx);
        } else {
            self.compare_session_with_disk(cx);
            let (file, text) = match TextFile::open(&path) {
                Ok(opened) => opened,
                // Not text.
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    self.open_viewer(path, window, cx);
                    return true;
                }
                Err(error) => {
                    self.status = tr!(
                        "Cannot open {path}: {error}",
                        path = path.display(),
                        error = crate::problem::explain(&error)
                    )
                    .into();
                    cx.notify();
                    return false;
                }
            };
            self.close_untouched_welcome(cx);
            let document = cx.new(|cx| Document::open(file, text, window, cx));
            self.add(document, window, cx);
        }
        true
    }

    fn open_place(
        &mut self,
        path: &Path,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Documents that are not saved yet have no file to open.
        let untitled = self.tabs.documents.iter().position(|it| {
            let document = it.document.read(cx);
            document.path().is_none() && document.place() == path
        });
        if let Some(index) = untitled {
            self.activate(index, window, cx);
        } else if !self.open_as_text(path, window, cx) {
            return;
        }
        let Some(document) = self.active_document() else {
            return;
        };
        let editor = document.read(cx).editor.clone();
        editor.update(cx, |editor, cx| match &place.range {
            Some(range) => editor.go_to_offset(range.start, window, cx),
            None => editor.go_to_line(place.line, window, cx),
        });
    }

    fn show_in_preview(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.active_document().cloned() else {
            return;
        };
        let caret = document.read(cx).editor.read(cx).caret(cx);
        self.show_place_in_preview(&document, caret, cx);
    }

    /// `place` is an offset in the text of `document`, and its line from 1.
    fn show_place_in_preview(
        &mut self,
        document: &Entity<Document>,
        place: (usize, usize),
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.preview_of(document, cx) else {
            return;
        };
        let path = document.read(cx).place();
        self.status = "".into();
        preview.update(cx, |preview, cx| preview.show_text_at(path, place, cx));
    }

    fn close_untouched_welcome(&mut self, cx: &App) {
        self.tabs.documents.retain(|it| {
            let document = it.document.read(cx);
            document.path().is_some() || document.is_dirty()
        });
    }

    /// Opens another folder in place of the one that is open: its files
    /// close first, once their changes are saved or discarded. Files from
    /// outside it, and new ones not saved yet, stay. `then` runs in the new
    /// folder, at once when nothing needs saving.
    fn change_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let old = self.folder.clone();
        let canonical = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        let closing: Vec<_> = match &old {
            Some(old) if *old != canonical => self
                .tabs
                .documents
                .iter()
                .map(|it| it.document.clone())
                .filter(|it| it.read(cx).path().is_some_and(|it| it.starts_with(old)))
                .collect(),
            _ => Vec::new(),
        };
        let dirty: Vec<_> = closing
            .iter()
            .filter(|it| it.read(cx).is_dirty())
            .cloned()
            .collect();
        let open = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.tabs
                .documents
                .retain(|it| !closing.contains(&it.document));
            if this.folder.as_ref() != Some(&canonical) {
                this.open_folder(folder, window, cx);
            }
            this.activate(0, window, cx);
            then(this, window, cx);
        };
        if dirty.is_empty() {
            return open(self, window, cx);
        }
        let settled = self.settle_changes(dirty, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if settled.await {
                this.update_in(cx, open).ok();
            }
        })
        .detach();
    }

    fn open_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // A session belongs to one folder, and so does a shared folder.
        self.end_session(cx);
        self.sharing.sealed = None;
        self.show_folder(folder, window, cx);
        self.keep_daily_version(cx);
        self.open_sealed(cx);
        self.return_to_server(window, cx);
    }

    fn show_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let folder = folder.canonicalize().unwrap_or(folder);
        self.close_untouched_welcome(cx);
        self.tabs.active = 0;
        recent::remember(&folder, cx);
        self.recent = recent::existing(cx);
        self.folder = Some(folder.clone());
        // What was allowed for another shared project is not for this one.
        if self.is_shared(cx) {
            Settings::update(cx, |it| it.begin_session(Some(&folder)));
        }
        self.read_versions();
        self.comments = ProjectComments::default();
        self.load_comments(cx);
        // Typst files may now refer to the whole folder.
        self.previews.clear();
        // Language servers look after one folder each.
        self.servers.clear();
        // So do agents.
        self.chats = None;
        self.chat_is_shown = false;
        self.git = None;
        self.attach_language_servers(cx);
        self.scan_folder(cx);
        self.watch_folder(window, cx);
        // Shows the preview again.
        self.activate(0, window, cx);
    }

    fn scan_folder(&mut self, cx: &mut Context<Self>) {
        self.compare_session_with_disk(cx);
        self.follow_documents(cx);
        self.reload_viewers(cx);
        self.refresh_outline(cx);
        self.refresh_git(cx);
        self.scan_tree(cx);
    }

    /// Lists the files again, and finds the main files.
    fn scan_tree(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        self.scanning = cx.spawn(async move |this, cx| {
            let work = async move { (scan(&folder), structure::main_files(&folder)) };
            let (entries, main_files) = cx.background_spawn(work).await;
            this.update(cx, |this, cx| {
                if this.main_files.update(main_files) {
                    cx.notify();
                }
                this.files.update(cx, |files, cx| {
                    let mut expanded = Vec::new();
                    let mut index = 0;
                    while let Some(entry) = files.entry(index) {
                        if entry.is_expanded() {
                            expanded.push(entry.item().id.clone());
                        }
                        index += 1;
                    }
                    files.set_items(tree_items(entries, &expanded), cx);
                });
            })
            .ok();
        });
    }

    /// Other programs may have changed files while we were in the background.
    fn look_for_outside_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scan_folder(cx);
        self.load_comments(cx);
        for open in &self.tabs.documents {
            open.document
                .update(cx, |document, cx| document.reload(window, cx));
        }
        self.refresh_live_previews(cx);
    }

    /// The file to compile to see `document`: the project's main file, the
    /// one a LaTeX comment names, or the document itself.
    fn main_file_of(&self, document: &Document, cx: &App) -> Option<PathBuf> {
        match document.path() {
            Some(path) => self.main_file_for(path, &document.text(cx), cx),
            None => Some(document.place()),
        }
    }

    pub(super) fn main_file_for(&self, path: &Path, text: &str, cx: &App) -> Option<PathBuf> {
        let language = language_of(path);
        if let Some(main) = self.chosen_main_file(cx)
            && self.folder.as_ref().is_some_and(|it| path.starts_with(it))
            && (language_of(main) == language || language == "bibtex")
            && main.exists()
        {
            return Some(main.clone());
        }
        if language == "latex"
            && let Some(root) = root_comment(text)
            && let Ok(root) = path.parent()?.join(root).canonicalize()
            && can_compile(&root)
        {
            return Some(root);
        }
        let is_part = match language {
            "latex" => !text.contains("\\documentclass"),
            "typst" => true,
            _ => false,
        };
        if is_part && let Some(main) = self.main_files.of(path) {
            return Some(main.clone());
        }
        can_compile(path).then(|| path.to_path_buf())
    }

    /// Shows the previews of other main files if necessary.
    fn use_main_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for index in 0..self.tabs.documents.len() {
            let document = self.tabs.documents[index].document.clone();
            self.ensure_preview_of(&document, window, cx);
        }
        self.drop_unused_previews(cx);
        self.refresh_outline(cx);
        cx.notify();
    }

    fn chosen_main_file<'a>(&self, cx: &'a App) -> Option<&'a PathBuf> {
        cx.global::<Settings>()
            .main_files
            .get(self.folder.as_ref()?)
    }

    fn choose_main_file(
        &mut self,
        main: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        Settings::update(cx, |settings| {
            match main {
                Some(main) => settings.main_files.insert(folder, main),
                None => settings.main_files.remove(&folder),
            };
        });
        self.reactivate(self.tabs.active, window, cx);
    }

    /// Creates and builds the preview if it does not exist yet.
    fn ensure_preview_of(
        &mut self,
        document: &Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(main) = self.main_file_of(document.read(cx), cx) else {
            return;
        };
        if self.previews.get(&main).is_some() {
            return;
        }
        let preview = match Preview::new(self.folder.as_deref(), &main, &self.versions) {
            Ok(preview) => cx.new(|_| preview),
            Err(error) => {
                self.status = tr!(
                    "No preview: {error}",
                    error = crate::problem::explain(&error)
                )
                .into();
                return;
            }
        };
        let subscriptions = [
            cx.observe(&preview, |this, preview, cx| {
                let pages = preview.read(cx).page_count();
                let before = this.page_counts.insert(preview.entity_id(), pages);
                if start::is_full_ream(before, pages) {
                    this.status = tr!("That's a full ream.").into();
                }
                this.mark_problems(&preview, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &preview,
                window,
                |this, preview, OpenSource(place), window, cx| {
                    let path = preview.read(cx).path_of(place);
                    this.open_place(&path, place, window, cx);
                },
            ),
        ];
        self.previews.insert(main, preview, subscriptions);
        self.refresh_preview_of(document, true, cx);
    }

    /// Rebuilds after a change, or after saving if `saved`.
    fn refresh_preview_of(
        &mut self,
        document: &Entity<Document>,
        saved: bool,
        cx: &mut Context<Self>,
    ) {
        if saved {
            // The file with them may be the one that was saved.
            self.use_versions(cx);
        }
        let Some(preview) = self.preview_of(document, cx) else {
            return;
        };
        if saved || preview.read(cx).is_live() {
            self.rebuild(&preview, cx);
        }
    }

    fn rebuild(&self, preview: &Entity<Preview>, cx: &mut Context<Self>) {
        let open = self
            .tabs
            .documents
            .iter()
            .map(|it| {
                let document = it.document.read(cx);
                (document.place(), document.text(cx))
            })
            .collect();
        let main = preview.read(cx).main().to_path_buf();
        let trust = self.trust(Some(&main), cx);
        preview.update(cx, |preview, cx| preview.refresh(open, trust, cx));
    }

    /// What the user allows LaTeX to do when it builds `main`: the settings
    /// for shared projects if others can change it or the open project, else
    /// those for their own.
    fn trust(&self, main: Option<&Path>, cx: &App) -> Trust {
        let settings = cx.global::<Settings>();
        if self.is_shared(cx) || main.is_some_and(|it| is_from_others(it, cx)) {
            Trust {
                shell_escape: settings.shared_shell_escape,
                latexmkrc: settings.shared_latexmkrc,
                lualatex: settings.shared_lualatex,
                reads_home: false,
            }
        } else {
            Trust {
                shell_escape: settings.own_shell_escape,
                latexmkrc: settings.own_latexmkrc,
                lualatex: !settings.no_own_lualatex,
                reads_home: true,
            }
        }
    }

    /// Whether others can change the open project, or could before: during
    /// a session, on a server or through a folder, and also later, without
    /// a connection. A copy in the folder for joined projects counts as
    /// shared, as nothing else may tell where it came from.
    pub(super) fn is_shared(&self, cx: &App) -> bool {
        if self.sharing.session.is_some()
            || self.sharing.sealed.is_some()
            || self.sharing.returning.is_some()
        {
            return true;
        }
        self.folder
            .as_deref()
            .is_some_and(|folder| is_from_others(folder, cx))
    }

    /// From now on, this project counts as shared, also after the
    /// session or without the shared folder.
    pub(super) fn mark_shared(folder: &Path, cx: &mut App) {
        if !cx.global::<Settings>().from_others.contains(folder) {
            let folder = folder.to_path_buf();
            Settings::update(cx, |it| {
                it.from_others.insert(folder);
            });
        }
    }

    /// Shows changes in files that are not open, such as images.
    fn refresh_live_previews(&mut self, cx: &mut Context<Self>) {
        self.use_versions(cx);
        self.refresh_previews(false, |_| true, cx);
    }

    /// Rebuilds once per main file of the open documents.
    pub(super) fn refresh_previews(
        &mut self,
        saved: bool,
        is_wanted: impl Fn(&Preview) -> bool,
        cx: &mut Context<Self>,
    ) {
        let mut seen = Vec::new();
        let documents: Vec<_> = self
            .tabs
            .documents
            .iter()
            .map(|it| it.document.clone())
            .collect();
        for document in documents {
            let preview = self.preview_of(&document, cx);
            if let Some(preview) = preview.filter(|it| !seen.contains(it))
                && is_wanted(preview.read(cx))
            {
                seen.push(preview);
                self.refresh_preview_of(&document, saved, cx);
            }
        }
    }

    fn preview_of(&self, document: &Entity<Document>, cx: &App) -> Option<Entity<Preview>> {
        let main = self.main_file_of(document.read(cx), cx)?;
        self.previews.get(&main).cloned()
    }

    fn active_preview(&self, cx: &App) -> Option<Entity<Preview>> {
        self.preview_of(self.active_document()?, cx)
    }

    fn zoom_preview(&self, factor: f32, cx: &mut Context<Self>) {
        if let Some(viewer) = self.shown_viewer() {
            viewer.update(cx, |viewer, cx| viewer.zoom_by(factor, cx));
        } else if let Some(preview) = self.active_preview(cx) {
            preview.update(cx, |preview, cx| preview.zoom_by(factor, None, cx));
        }
    }

    fn drop_unused_previews(&mut self, cx: &App) {
        let used: Vec<_> = self
            .tabs
            .documents
            .iter()
            .filter_map(|it| self.main_file_of(it.document.read(cx), cx))
            .collect();
        self.previews.keep_only(&used);
    }

    fn mark_problems(&self, preview: &Entity<Preview>, cx: &mut Context<Self>) {
        for open in &self.tabs.documents {
            if self.preview_of(&open.document, cx).as_ref() != Some(preview) {
                continue;
            }
            let document = open.document.read(cx);
            let path = document.place();
            let editor = document.editor.clone();
            let problems: Vec<Problem> = {
                let preview = preview.read(cx);
                preview
                    .problems
                    .iter()
                    .filter(|it| {
                        it.place
                            .as_ref()
                            .is_some_and(|it| preview.path_of(it) == path)
                    })
                    .cloned()
                    .collect()
            };
            editor.update(cx, |editor, cx| {
                editor.show_problems(&problems.iter().collect::<Vec<_>>(), cx);
            });
        }
    }

    /// Saves, asking for a place or a decision if needed. Resolves to whether
    /// the document is saved.
    fn save(
        &mut self,
        document: Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let needs_place = document.read(cx).path().is_none();
        self.save_at(document, needs_place, window, cx)
    }

    /// Asks for a new place if `needs_place`.
    fn save_at(
        &mut self,
        document: Entity<Document>,
        needs_place: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let path = document.read(cx).path();
        let name = path.and_then(Path::file_name);
        let name = name.map_or_else(
            || {
                let place = document.read(cx).place();
                let extension = place.extension().unwrap_or_default().to_string_lossy();
                format!("untitled.{extension}")
            },
            |it| it.to_string_lossy().into_owned(),
        );
        let folder = path.and_then(Path::parent).map(Path::to_path_buf);
        let folder = folder
            .or_else(|| self.folder.clone())
            .or_else(dirs::home_dir);
        cx.spawn_in(window, async move |this, cx| {
            if needs_place {
                let folder = folder.unwrap_or_default();
                let Ok(answer) = cx.update(|_, cx| cx.prompt_for_new_path(&folder, Some(&name)))
                else {
                    return false;
                };
                let path = match answer.await {
                    Ok(Ok(Some(path))) => path,
                    Ok(Err(error)) => {
                        this.update(cx, |this, cx| {
                            this.status = tr!(
                                "Cannot show the file dialog: {error}",
                                error = crate::problem::explain(&error)
                            )
                            .into();
                            cx.notify();
                        })
                        .ok();
                        return false;
                    }
                    _ => return false,
                };
                // Two tabs with one file would overwrite each other.
                let is_open = this.update(cx, |this, cx| {
                    let is_open = this.tabs.documents.iter().any(|it| {
                        it.document != document && it.document.read(cx).path() == Some(&path)
                    });
                    if is_open {
                        this.status = tr!("Not saved: that file is open in another tab").into();
                        cx.notify();
                    }
                    is_open
                });
                if is_open.unwrap_or(true) {
                    return false;
                }
                // What the creators put into it moves to files of its own.
                this.update_in(cx, |this, window, cx| {
                    this.move_out_created(&document, &path, window, cx)
                })
                .ok();
                match TextFile::create(&path) {
                    Ok(file) => document.update(cx, |document, cx| document.set_file(file, cx)),
                    Err(error) => {
                        this.update(cx, |this, cx| this.report_save(Err(error), cx))
                            .ok();
                        return false;
                    }
                }
            } else if document.update(cx, |document, cx| document.conflicts_with_disk(cx)) {
                let question = cx.update(|window, cx| {
                    let name = document.read(cx).title();
                    window.prompt(
                        PromptLevel::Warning,
                        &tr!("Another program changed {name}.", name = name),
                        Some(tr!("Saving replaces that version with yours.")),
                        &[
                            PromptButton::new(tr!("Overwrite")),
                            PromptButton::cancel(tr!("Cancel")),
                        ],
                        cx,
                    )
                });
                let Ok(question) = question else {
                    return false;
                };
                if question.await != Ok(0) {
                    return false;
                }
            }
            this.update_in(cx, |this, window, cx| {
                let result = document.update(cx, |document, cx| document.save(cx));
                let saved = result.is_ok();
                this.report_save(result, cx);
                if saved {
                    let folder = document.read(cx).path().and_then(Path::parent);
                    let folder = folder.map(Path::to_path_buf);
                    if let Some(folder) = folder.filter(|_| needs_place && this.folder.is_none()) {
                        // A first file, saved with no folder open: its folder
                        // becomes the project, with this file in front.
                        this.open_folder(folder, window, cx);
                        let index = this
                            .tabs
                            .documents
                            .iter()
                            .position(|it| it.document == document);
                        if let Some(index) = index {
                            this.activate(index, window, cx);
                        }
                    } else if needs_place {
                        this.attach_language_server(&document, cx);
                    }
                    this.ensure_preview_of(&document, window, cx);
                    this.refresh_preview_of(&document, true, cx);
                    this.drop_unused_previews(cx);
                    this.scan_folder(cx);
                }
                saved
            })
            .unwrap_or(false)
        })
    }

    /// Nothing is open at all.
    fn is_start_page(&self) -> bool {
        self.folder.is_none() && self.tab_count() == 0
    }

    fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.active_document().cloned() else {
            return;
        };
        if self.is_viewer(cx) {
            return;
        }
        let text = document.read(cx).text(cx);
        let language = language_of(&document.read(cx).place());
        let work = cx.background_spawn({
            let text = text.clone();
            async move { ream_language::format::format(&text, language) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            this.update_in(cx, |this, window, cx| {
                this.status = match result {
                    // Whoever types now can try again.
                    Ok(_) if document.read(cx).text(cx) != text => {
                        tr!("Not formatted: the text changed meanwhile").into()
                    }
                    Ok(new) if new == text => tr!("The layout is tidy already").into(),
                    Ok(new) => {
                        let editor = document.read(cx).editor.clone();
                        editor.update(cx, |it, cx| it.change_lines(&new, window, cx));
                        tr!("Formatted").into()
                    }
                    Err(error) => tr!(
                        "Not formatted: {error}",
                        error = crate::problem::explain(&error)
                    )
                    .into(),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// In the language that the settings choose.
    fn new_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = cx.global::<Settings>().new_documents;
        self.new_document_in(kind, window, cx);
    }

    fn new_document_in(&mut self, kind: NewDocuments, window: &mut Window, cx: &mut Context<Self>) {
        let (text, language, caret) = match kind {
            // The first one shows what Ream does.
            NewDocuments::Typst if self.is_start_page() => (
                format!("{}{WELCOME}", start::typst_document()),
                "typst",
                None,
            ),
            NewDocuments::Typst => {
                let text = start::typst_document();
                let caret = text.len();
                (text, "typst", Some(caret))
            }
            NewDocuments::Latex => {
                let (text, caret) = start::latex_document(&cx.global::<Settings>().name);
                (text, "latex", Some(caret))
            }
        };
        self.close_untouched_welcome(cx);
        let document = cx.new(|cx| Document::untitled(&text, language, window, cx));
        self.add(document.clone(), window, cx);
        if let Some(caret) = caret {
            let editor = document.read(cx).editor.clone();
            editor.update(cx, |editor, cx| editor.go_to_offset(caret, window, cx));
        }
    }

    /// LaTeX only sees saved files, so this saves first.
    fn build_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.active_document().cloned() else {
            return;
        };
        let preview = self.active_preview(cx);
        if let Some(preview) = &preview {
            preview.read(cx).must_run();
        }
        let is_live = preview.is_some_and(|it| it.read(cx).is_live());
        if document.read(cx).is_dirty() && !is_live {
            self.save(document, window, cx).detach();
        } else {
            self.refresh_preview_of(&document, true, cx);
            if is_live {
                self.status = tr!("Built. Ream also does this by itself while you type.").into();
                cx.notify();
            }
        }
    }

    /// Saves once typing pauses, if the user wants that. Never asks anything:
    /// documents that need a decision stay unsaved.
    fn schedule_autosave(&mut self, document: &Entity<Document>, cx: &mut Context<Self>) {
        if !self.saves_by_itself(cx) {
            return;
        }
        let Some(open) = self
            .tabs
            .documents
            .iter_mut()
            .find(|it| &it.document == document)
        else {
            return;
        };
        let document = document.clone();
        open.autosave = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |this, cx| {
                // The setting may have changed, or a question about this very
                // document may be open.
                let wanted = this.saves_by_itself(cx) && !this.asking;
                let state = document.read(cx);
                if !wanted || !state.is_dirty() || state.path().is_none() {
                    return;
                }
                if state.is_deleted() {
                    let name = state.title();
                    this.status = tr!(
                        "Not saved: {name} was deleted. Save it to keep it.",
                        name = name
                    )
                    .into();
                    cx.notify();
                } else if document.update(cx, |document, cx| document.conflicts_with_disk(cx)) {
                    let name = document.read(cx).title();
                    this.status = tr!(
                        "Not saved: another program changed {name}. Save it to decide.",
                        name = name
                    )
                    .into();
                    cx.notify();
                } else if let Err(error) = document.update(cx, |document, cx| document.save(cx)) {
                    this.report_save(Err(error), cx);
                } else if this
                    .preview_of(&document, cx)
                    .is_some_and(|preview| !preview.read(cx).is_live())
                {
                    this.refresh_preview_of(&document, true, cx);
                }
            })
            .ok();
        });
    }

    fn toggle_autosave(&mut self, cx: &mut Context<Self>) {
        Settings::update(cx, |settings| settings.autosave = !settings.autosave);
        self.schedule_autosaves(cx);
    }

    /// Others see changes at once, so a session does not wait for saving.
    fn saves_by_itself(&self, cx: &App) -> bool {
        match &self.sharing.session {
            // Files that are being merged must not change.
            Some(open) => open.session.read(cx).is_complete(),
            None => self.is_sealed() || cx.global::<Settings>().autosave,
        }
    }

    fn schedule_autosaves(&mut self, cx: &mut Context<Self>) {
        let documents: Vec<_> = self
            .tabs
            .documents
            .iter()
            .map(|it| it.document.clone())
            .collect();
        for document in documents {
            self.schedule_autosave(&document, cx);
        }
    }

    /// Writes the document that the preview shows to a place the user picks.
    fn export_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let write = |pdf: Arc<Vec<u8>>, path: PathBuf| {
            std::fs::write(&path, &*pdf)?;
            Ok(path.display().to_string())
        };
        self.export("pdf", write, window, cx);
    }

    fn export_pictures(
        &mut self,
        format: pictures::Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let write = move |pdf, path: PathBuf| {
            let files = pictures::export(pdf, format, &path)?;
            Ok(match &files[..] {
                [first, .., last] => {
                    let last = last.file_name().unwrap_or_default().to_string_lossy();
                    format!("{} to {last}", first.display())
                }
                _ => files.iter().map(|it| it.display().to_string()).collect(),
            })
        };
        self.export(format.ending(), write, window, cx);
    }

    /// Asks for a place and lets `write` put the document there, which returns
    /// what to call the result.
    fn export(
        &mut self,
        ending: &str,
        write: impl FnOnce(Arc<Vec<u8>>, PathBuf) -> anyhow::Result<String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main = self
            .active_document()
            .and_then(|document| self.main_file_of(document.read(cx), cx));
        let preview = self.active_preview(cx);
        let Some((main, preview)) = main.zip(preview) else {
            self.status = tr!("This file has no preview to export").into();
            return cx.notify();
        };
        let Some(pdf) = preview.read(cx).pdf.clone() else {
            self.status = tr!("Nothing to export yet: there is no finished preview").into();
            return cx.notify();
        };
        let outdated = preview.read(cx).problems.iter().any(|it| it.is_error);
        let folder = match main.parent() {
            Some(folder) if main.exists() => folder.to_path_buf(),
            _ => dirs::home_dir().unwrap_or_default(),
        };
        let name = main.with_extension(ending);
        let name = name.file_name().map(|it| it.to_string_lossy());
        let answer = cx.prompt_for_new_path(&folder, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let say = |this: &mut Self, status: String, cx: &mut Context<Self>| {
                this.status = status.into();
                cx.notify();
            };
            let status = match answer.await {
                Ok(Ok(Some(path))) => {
                    this.update(cx, |this, cx| say(this, tr!("Exporting…").into(), cx))
                        .ok();
                    match cx.background_spawn(async move { write(pdf, path) }).await {
                        Ok(shown) if outdated => {
                            tr!(
                                "Exported {shown}, from before the current errors",
                                shown = shown
                            )
                        }
                        Ok(shown) => tr!("Exported {shown}", shown = shown),
                        Err(error) => {
                            tr!(
                                "Could not export: {error}",
                                error = crate::problem::explain(&error)
                            )
                        }
                    }
                }
                Ok(Err(error)) => tr!(
                    "Cannot show the file dialog: {error}",
                    error = crate::problem::explain(&error)
                ),
                _ => return,
            };
            this.update(cx, |this, cx| say(this, status, cx)).ok();
        })
        .detach();
    }

    fn report_save(&mut self, result: std::io::Result<()>, cx: &mut Context<Self>) {
        self.restored = None;
        self.status = match result {
            Ok(()) => tr!("Saved").into(),
            Err(error) => tr!(
                "Could not save: {error}",
                error = crate::problem::explain(&error)
            )
            .into(),
        };
        cx.notify();
    }

    /// Saves or discards changes as the user decides. Resolves to whether the
    /// documents may be closed.
    fn settle_changes(
        &mut self,
        documents: Vec<Entity<Document>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let dirty: Vec<_> = documents
            .into_iter()
            .filter(|document| document.read(cx).is_dirty())
            .collect();
        if dirty.is_empty() {
            return Task::ready(true);
        }
        if self.asking {
            return Task::ready(false);
        }
        self.asking = true;
        let names: Vec<_> = dirty
            .iter()
            .map(|document| document.read(cx).title().to_string())
            .collect();
        let answer = window.prompt(
            PromptLevel::Warning,
            tr!("Save your changes?"),
            Some(&tr!("Not saved yet: {names}", names = names.join(", "))),
            &[
                PromptButton::new(tr!("Save")),
                PromptButton::new(tr!("Discard")),
                PromptButton::cancel(tr!("Cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, _| this.asking = false).ok();
            match answer {
                Ok(0) => {
                    for document in dirty {
                        let Ok(saved) =
                            this.update_in(cx, |this, window, cx| this.save(document, window, cx))
                        else {
                            return false;
                        };
                        if !saved.await {
                            return false;
                        }
                    }
                    true
                }
                Ok(1) => {
                    for document in dirty {
                        document.update(cx, |document, cx| document.forget_backup(cx));
                    }
                    true
                }
                _ => false,
            }
        })
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.tabs.documents.get(index).map(|it| it.document.clone()) else {
            return;
        };
        let settled = self.settle_changes(vec![document.clone()], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if !settled.await {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                // Other tabs may have moved while the question was open.
                let Some(index) = this
                    .tabs
                    .documents
                    .iter()
                    .position(|it| it.document == document)
                else {
                    return;
                };
                this.tabs.documents.remove(index);
                let path = document.read(cx).path().map(Path::to_path_buf);
                for server in this.servers.values().flatten() {
                    if let Some(path) = &path {
                        server.close(path);
                    }
                }
                let active = if index < this.tabs.active {
                    this.tabs.active - 1
                } else {
                    this.tabs
                        .active
                        .min(this.tabs.documents.len().saturating_sub(1))
                };
                this.reactivate(active, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Whether the window may close right now. Otherwise asks, and closes it
    /// afterwards if the user agrees.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let documents: Vec<_> = self
            .tabs
            .documents
            .iter()
            .map(|it| it.document.clone())
            .collect();
        if !documents.iter().any(|it| it.read(cx).is_dirty()) {
            self.end_session(cx);
            return true;
        }
        let settled = self.settle_changes(documents, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if settled.await {
                this.update(cx, |this, cx| this.end_session(cx)).ok();
                cx.update(|window, _| window.remove_window()).ok();
            }
        })
        .detach();
        false
    }

    fn ask_for_path(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let path = match answer.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(error)) => {
                    this.update(cx, |this, cx| {
                        this.status = tr!(
                            "Cannot show the file dialog: {error}",
                            error = crate::problem::explain(&error)
                        )
                        .into();
                        cx.notify();
                    })
                    .ok();
                    None
                }
                _ => None,
            };
            let Some(path) = path else { return };
            this.update_in(cx, |this, window, cx| {
                if folder {
                    this.change_folder(path, window, cx, |_, _, _| {});
                } else {
                    this.open_path(&path, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let main = self.chosen_main_file(cx).cloned();
        let menu_main = main.clone();
        let menu_this = this.clone();
        tree(&self.files, move |index, entry, selected, _, _| {
            let path = path_of(entry);
            let icon = match (entry.is_folder(), entry.is_expanded()) {
                (true, true) => IconName::FolderOpen,
                (true, false) => IconName::Folder,
                (false, _) => IconName::FileText,
            };
            let is_main = main.as_ref() == Some(&path);
            let item = ListItem::new(index)
                .selected(selected)
                .pl(px(8. + 14. * entry.depth() as f32))
                .py_0p5()
                .child(
                    div()
                        .id("name")
                        // Screen readers read the chosen row, although the
                        // focus is on the whole tree.
                        .when(selected, |row| {
                            row.role(Role::TreeItem)
                                .aria_label(entry.item().label.clone())
                                .aria_selected(true)
                                .aria_level(entry.depth() + 1)
                                .when(entry.is_folder(), |row| {
                                    row.aria_expanded(entry.is_expanded())
                                })
                                .aria_active_descendant()
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(icon).small())
                        .child(entry.item().label.clone())
                        .when(is_main, |row| row.child(Icon::new(IconName::Star).xsmall())),
                );
            let this = this.clone();
            // Files and folders go elsewhere in the tree by dragging them.
            let item = item.on_drag(DraggedFile(path.clone()), |file, _, _, cx| {
                cx.new(|_| file.clone())
            });
            if entry.is_folder() {
                let (moving, target) = (this.clone(), path.clone());
                return item
                    .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().accent))
                    .drag_over::<DraggedFile>(|style, _, _, cx| style.bg(cx.theme().accent))
                    .on_drop(move |files: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        this.update(cx, |this, cx| this.copy_files(files, path.clone(), cx))
                            .ok();
                    })
                    .on_drop(move |file: &DraggedFile, window, cx| {
                        cx.stop_propagation();
                        moving
                            .update(cx, |this, cx| {
                                this.move_into_folder(&file.0, &target, window, cx)
                            })
                            .ok();
                    });
            }
            // Next to this file.
            let (moving, target) = (this.clone(), path.parent().map(Path::to_path_buf));
            let item = item.on_drop(move |file: &DraggedFile, window, cx| {
                cx.stop_propagation();
                if let Some(target) = &target {
                    moving
                        .update(cx, |this, cx| {
                            this.move_into_folder(&file.0, target, window, cx)
                        })
                        .ok();
                }
            });
            item.on_click(move |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.follow(None, window, cx);
                    this.open_path(&path, window, cx);
                })
                .ok();
            })
        })
        .context_menu(move |_, entry, menu, _, _| {
            let path = path_of(entry);
            let item = |label, action: fn(&mut Self, PathBuf, &mut Window, &mut Context<Self>)| {
                let (this, path) = (menu_this.clone(), path.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| action(this, path.clone(), window, cx))
                        .ok();
                })
            };
            // New things go into a folder, or next to a file.
            let menu = if entry.is_folder() {
                menu.item(item(tr!("New file…"), |this, path, window, cx| {
                    this.ask_for_name(Naming::NewFile(path), window, cx);
                }))
                .item(item(tr!("New folder…"), |this, path, window, cx| {
                    this.ask_for_name(Naming::NewFolder(path), window, cx);
                }))
                .separator()
            } else if let Some(kind) = editable::kind_of_created(&path) {
                menu.item(item(kind.edit_label(), |this, path, window, cx| {
                    this.edit_created(path, window, cx);
                }))
                .separator()
            } else if can_compile(&path) {
                let is_main = menu_main.as_ref() == Some(&path);
                menu.item(
                    item(tr!("Main file"), |this, path, window, cx| {
                        let is_main = this.chosen_main_file(cx) == Some(&path);
                        this.choose_main_file((!is_main).then_some(path), window, cx);
                    })
                    .checked(is_main),
                )
                .separator()
            } else {
                menu
            };
            menu.item(item(tr!("Rename…"), |this, path, window, cx| {
                this.ask_for_name(Naming::Rename(path), window, cx);
            }))
            .item(item(tr!("Move to trash…"), Self::delete).danger())
        })
        .size_full()
    }

    /// The folder's name, with buttons to create things directly in it.
    fn render_folder_title(
        &self,
        folder: &Path,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = folder.file_name().unwrap_or(folder.as_os_str());
        let button = |id, icon, label, naming: fn(PathBuf) -> Naming| {
            let folder = folder.to_path_buf();
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(label)
                .accessibility_label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_for_name(naming(folder.clone()), window, cx);
                }))
        };
        let new_file = button(
            "new-file",
            IconName::FilePlus,
            tr!("New file"),
            Naming::NewFile,
        );
        let new_folder = button(
            "new-folder",
            IconName::FolderPlus,
            tr!("New folder"),
            Naming::NewFolder,
        );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(name.to_string_lossy().into_owned()),
            )
            .child(new_file)
            .child(new_folder)
    }

    fn mood(&self, cx: &App) -> Mood {
        let preview = self.active_preview(cx);
        let preview = preview.as_ref().map(|it| it.read(cx));
        let chats = self.chats.as_ref();
        if preview.is_some_and(|it| it.is_busy)
            || chats.is_some_and(|it| it.read(cx).is_working(cx))
        {
            Mood::Busy
        } else if preview.is_some_and(|it| it.problems.iter().any(|it| it.is_error)) {
            Mood::Trouble
        } else {
            Mood::Calm
        }
    }

    /// Such as `paper.tex – thesis – Ream`.
    fn title(&self, cx: &App) -> SharedString {
        let document = self.active_document().map(|it| it.read(cx).title());
        let folder = self.folder.as_deref().and_then(Path::file_name);
        let folder = folder.map(|it| it.to_string_lossy().into_owned().into());
        let parts: Vec<SharedString> = [document, folder, Some("Ream".into())]
            .into_iter()
            .flatten()
            .collect();
        parts.join(" – ").into()
    }

    /// Some Linux desktops, such as GNOME, leave the title bar with its buttons
    /// to the application. Everyone else draws one around the window.
    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // As wide as its menus.
        let menus = self.panes.wrap(Pane::Menus, self.menu_bar.clone());
        let menus = menus.flex().flex_none();
        if cfg!(target_os = "macos") {
            return None;
        }
        if !matches!(window.window_decorations(), Decorations::Client { .. }) {
            let row = menus.px_2().py_0p5();
            return Some(
                row.border_b_1()
                    .border_color(cx.theme().border)
                    .into_any_element(),
            );
        }
        let this = cx.weak_entity();
        let title = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .px_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(self.title.clone());
        Some(
            TitleBar::new()
                .child(menus)
                .child(title)
                .on_close_window(move |_, window, cx| {
                    let may_close = this.update(cx, |this, cx| this.may_close(window, cx));
                    if may_close.unwrap_or(true) {
                        window.remove_window();
                    }
                })
                .into_any_element(),
        )
    }

    /// Brings the menus up to date with what can be done now.
    fn update_menus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let preview = self.active_preview(cx);
        let preview = preview.as_ref().map(|it| it.read(cx));
        let settings = cx.global::<Settings>();
        let state = MenuState {
            has_document: self.active_document().is_some(),
            has_preview: preview.is_some(),
            has_pdf: preview.is_some_and(|it| it.document().is_some())
                || self
                    .shown_viewer()
                    .is_some_and(|it| it.read(cx).pdf_path().is_some()),
            has_log: preview.is_some_and(|it| it.log.is_some()),
            has_folder: self.folder.is_some(),
            shows_chat: self.chat_is_shown,
            has_session: self.sharing.session.is_some(),
            shows_session_chat: self
                .sharing
                .session
                .as_ref()
                .is_some_and(|it| it.chat_is_shown),
            shows_comments: self.comments.panel.is_some(),
            shows_git: self.git.is_some(),
            shows_log: self.show_log,
            fits: preview.is_some_and(Preview::fits),
            shows_outline: !settings.hide_outline,
            autosave: settings.autosave,
            dim_pages: settings.dim_pages,
            appearance: settings.appearance,
            // Without the one that is open.
            recent: (self.recent.iter())
                .filter(|it| Some(*it) != self.folder.as_ref())
                .cloned()
                .collect(),
            language: ream_i18n::language(),
        };
        if self.menu_state.as_ref() == Some(&state) {
            return;
        }
        self.menu_state = Some(state.clone());
        // Not while drawing.
        cx.defer_in(window, move |this, _, cx| {
            set_menus(&state, cx);
            this.menu_bar.update(cx, AppMenuBar::reload);
        });
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let tabs = self.tabs.documents.iter().enumerate().map(|(index, open)| {
            let document = open.document.read(cx);
            let title = document.title();
            let label = if document.is_dirty() {
                format!("● {title}")
            } else {
                title.to_string()
            };
            Tab::new().label(label).suffix(
                Button::new(("close", index))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .accessibility_label(tr!("Close {title}", title = title))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_tab(index, window, cx);
                    })),
            )
        });
        let tabs: Vec<_> = tabs.collect();
        let viewer_tabs = self.render_viewer_tabs(cx);
        TabBar::new("tabs")
            .selected_index(self.active_tab())
            .children(tabs)
            .children(viewer_tabs)
            .on_click(move |index, window, cx| {
                this.update(cx, |this, cx| {
                    this.follow(None, window, cx);
                    this.activate_tab(*index, window, cx);
                })
                .ok();
            })
            .suffix(self.render_tools(cx))
    }

    fn render_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let dark = cx.theme().is_dark();
        let icon = if dark { IconName::Sun } else { IconName::Moon };
        let hint = if dark {
            tr!("Light mode")
        } else {
            tr!("Dark mode")
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .child(
                Button::new("open-folder")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::FolderOpen))
                    .tooltip(tr!("Open folder"))
                    .accessibility_label(tr!("Open folder"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.ask_for_path(true, window, cx);
                    })),
            )
            .children(self.active_preview(cx).map(|preview| {
                let hint = if preview.read(cx).is_live() {
                    tr!("Build now. Not needed: the preview follows while you type.")
                } else {
                    tr!("Save and build now. Not needed: every save builds.")
                };
                Button::new("build")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Hammer))
                    .tooltip(hint)
                    .accessibility_label(tr!("Build now"))
                    .on_click(cx.listener(|this, _, window, cx| this.build_now(window, cx)))
            }))
            .child(
                Button::new("export")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::FileDown))
                    .tooltip(tr!("Export PDF"))
                    .accessibility_label(tr!("Export PDF"))
                    .on_click(cx.listener(|this, _, window, cx| this.export_pdf(window, cx))),
            )
            .child(
                Button::new("chat")
                    .ghost()
                    .small()
                    .selected(self.chat_is_shown)
                    .icon(Icon::new(IconName::Bot))
                    .tooltip(tr!("AI chat"))
                    .accessibility_label(tr!("AI chat"))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_chat(window, cx))),
            )
            .child(
                Button::new("comments")
                    .ghost()
                    .small()
                    .selected(self.comments.panel.is_some())
                    .icon(Icon::new(IconName::MessageSquareText))
                    .tooltip(tr!("Comments"))
                    .accessibility_label(tr!("Comments"))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_comments(window, cx))),
            )
            .child(
                Button::new("git")
                    .ghost()
                    .small()
                    .selected(self.git.is_some())
                    .icon(Icon::new(IconName::GitBranch))
                    .tooltip(tr!("Versions with Git"))
                    .accessibility_label(tr!("Versions with Git"))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_git(window, cx))),
            )
            .child(
                Button::new("sharing")
                    .ghost()
                    .small()
                    .selected(self.sharing.session.is_some())
                    .icon(Icon::new(IconName::Users))
                    .tooltip(tr!("Work together"))
                    .accessibility_label(tr!("Work together"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_sharing(window, cx))),
            )
            .child(
                Button::new("appearance")
                    .ghost()
                    .small()
                    .icon(Icon::new(icon))
                    .tooltip(hint)
                    .accessibility_label(hint)
                    .on_click(|_, window, cx| toggle_appearance(window, cx)),
            )
    }

    fn render_log(&self, log: Rc<Vec<SharedString>>, cx: &App) -> impl IntoElement + use<> {
        uniform_list("log", log.len(), move |range, _, _| {
            range
                .map(|line| div().px_3().whitespace_nowrap().child(log[line].clone()))
                .collect()
        })
        .h(px(250.))
        .flex_none()
        .border_t_1()
        .border_color(cx.theme().border)
        .font_family(cx.theme().mono_font_family.clone())
        .text_sm()
    }

    fn render_problems(
        &self,
        preview: &Entity<Preview>,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let count = preview.read(cx).problems.len();
        if count == 0 {
            return None;
        }
        // A build can report thousands; only those in sight are made.
        let this = cx.weak_entity();
        let preview = preview.clone();
        let rows = uniform_list("problem-rows", count, move |range, _, cx| {
            range
                .filter_map(|index| {
                    this.update(cx, |this, cx| this.render_problem(&preview, index, cx))
                        .ok()
                        .flatten()
                })
                .collect()
        });
        let height = (count as f32 * PROBLEM_HEIGHT).min(150.);
        Some(
            div()
                .id("problems")
                .h(px(height + 8.))
                .border_t_1()
                .border_color(cx.theme().border)
                .py_1()
                .child(rows.h_full()),
        )
    }

    fn render_problem(
        &self,
        preview: &Entity<Preview>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let has_packages = Tools::shared(cx).read(cx).has_packages();
        let preview = preview.read(cx);
        let problem = preview.problems.get(index)?;
        let place = problem.place.as_ref();
        let target = place.map(|place| (preview.path_of(place), place.clone()));
        let place = place.map(|it| format!("{}:{}", it.file.display(), it.line));
        let hints: String = problem.hints.iter().map(|it| format!(" ({it})")).collect();
        let missing = missing_file(&problem.message).filter(|_| has_packages);
        let install = missing.map(|file| render_install(file, cx));
        let font = missing_font(&problem.message)
            .and_then(|font| self.render_font_offer(index, font, target.as_ref(), cx));
        let biber = needs_biber(&problem.message).then(|| render_biber_offer(cx));
        let (icon, color) = if problem.is_error {
            (IconName::CircleX, cx.theme().danger)
        } else {
            (IconName::TriangleAlert, cx.theme().warning)
        };
        let kind = if problem.is_error {
            tr!("Error")
        } else {
            tr!("Warning")
        };
        let label = format!("{kind}: {}{hints}", problem.message);
        let label = match &place {
            Some(place) => format!("{label}, {place}"),
            None => label,
        };
        let row = div()
            .id(("problem", index))
            .h(px(PROBLEM_HEIGHT))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_0p5()
            .text_sm()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("{}{hints}", problem.message)),
            )
            .children(place.map(|place| {
                let muted = div().flex_none().text_color(cx.theme().muted_foreground);
                muted.child(place)
            }))
            .children(install)
            .children(font)
            .children(biber.flatten())
            .when_some(target, |row, (path, place)| {
                row.cursor_pointer()
                    .hover(|row| row.bg(cx.theme().muted))
                    .reachable(Role::Button, label, cx)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_place(&path, &place, window, cx);
                    }))
            });
        Some(row.into_any_element())
    }
}

/// Of a row in the list of problems.
const PROBLEM_HEIGHT: f32 = 26.;

/// Offers to install the package with a file that LaTeX did not find.
fn render_install(file: &str, cx: &App) -> impl IntoElement + use<> {
    let tools = Tools::shared(cx);
    let is_busy = tools.read(cx).is_changing_texlive();
    let problem = tools.read(cx).package_problem(file);
    let label = if is_busy {
        tr!("Installing…")
    } else {
        tr!("Install the package")
    };
    let file = file.to_string();
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Button::new(SharedString::from(format!("install-{file}")))
                .primary()
                .xsmall()
                .label(label)
                .disabled(is_busy)
                .on_click(move |_, _, cx| {
                    // The row would jump to the line.
                    cx.stop_propagation();
                    tools.update(cx, |tools, cx| tools.install_package(&file, cx));
                }),
        )
        .children(problem)
}

/// Offers the Biber that fits Tectonic, if there is one for this computer.
fn render_biber_offer(cx: &App) -> Option<impl IntoElement + use<>> {
    Tool::Biber.recommended()?;
    let tools = Tools::shared(cx);
    let is_busy = tools.read(cx).is_downloading(Tool::Biber);
    let problem = tools.read(cx).problem(Tool::Biber);
    let label = if is_busy {
        tr!("Downloading Biber…")
    } else {
        tr!("Get Biber")
    };
    let button = Button::new("get-biber")
        .primary()
        .xsmall()
        .label(label)
        .disabled(is_busy)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            tools.update(cx, |tools, cx| tools.install(Tool::Biber, cx));
        });
    let row = div().flex().items_center().gap_2();
    Some(row.child(button).children(problem))
}

/// What a creator made, as its file says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CreatedKind {
    Table,
    Diagram,
    Plot,
    Figure,
    Listing,
    Page,
    Slides,
}

impl CreatedKind {
    pub fn edit_label(self) -> &'static str {
        match self {
            Self::Table => tr!("Edit table…"),
            Self::Diagram => tr!("Edit diagram…"),
            Self::Plot => tr!("Edit plot…"),
            Self::Figure => tr!("Edit figure…"),
            Self::Listing => tr!("Edit listing…"),
            Self::Page => tr!("Edit page design…"),
            Self::Slides => tr!("Edit slides…"),
        }
    }
}

/// Handles a command that moves the focus. A menu gives the focus back to where
/// it was right after the command, so this waits for that.
fn after_menu<A: Clone + 'static>(
    cx: &Context<Workspace>,
    act: fn(&mut Workspace, &A, &mut Window, &mut Context<Workspace>),
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let this = cx.weak_entity();
    move |action, window, cx| {
        let (this, action) = (this.clone(), action.clone());
        window.defer(cx, move |window, cx| {
            this.update(cx, |this, cx| act(this, &action, window, cx))
                .ok();
        });
    }
}

/// Asks every window to quit. Only after the current event: the window that it
/// is for cannot be reached before.
fn quit_all(cx: &mut App) {
    cx.defer(|cx| {
        for window in cx.windows() {
            window
                .update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(Quit), cx)
                })
                .ok();
        }
    });
}

fn toggle_dim_pages(window: &mut Window, cx: &mut App) {
    Settings::update(cx, |it| it.dim_pages = !it.dim_pages);
    window.refresh();
}

fn path_of(entry: &TreeEntry) -> PathBuf {
    PathBuf::from(entry.item().id.as_ref())
}

fn tree_items(entries: Vec<Entry>, expanded: &[SharedString]) -> Vec<TreeItem> {
    entries
        .into_iter()
        // The tree identifies files by text.
        .filter_map(|entry| {
            let id = SharedString::from(entry.path.to_str()?.to_string());
            let is_expanded = expanded.contains(&id);
            let item = TreeItem::new(id, entry.name);
            Some(match entry.children {
                Some(children) => item
                    .folder(true)
                    .expanded(is_expanded)
                    .children(tree_items(children, expanded)),
                None => item,
            })
        })
        .collect()
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.look_here(cx);
        let title = self.title(cx);
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        self.update_menus(window, cx);
        if self.main_files.take_changed() && !self.tabs.documents.is_empty() {
            // Not while drawing.
            cx.defer_in(window, |this, window, cx| this.use_main_files(window, cx));
        }
        let preview = self.active_preview(cx);
        let problems = preview.as_ref().and_then(|preview| {
            self.render_problems(preview, cx)
                .map(IntoElement::into_any_element)
        });
        let log = preview.as_ref().and_then(|it| it.read(cx).log.clone());
        let log = log
            .filter(|_| self.show_log)
            .map(|log| self.render_log(log, cx));
        let panes = self.render_panes(preview.clone(), cx);
        let theme = cx.theme();
        let root = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.is_start_page() && this.start.key(&event.keystroke.key) {
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.open_dropped(files, window, cx);
            }))
            // A click beside the text does not stop the user from typing.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground);
        self.on_actions(root, cx)
            .children(self.render_title_bar(window, cx))
            .child(self.panes.wrap(Pane::Tabs, self.render_tabs(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_side_panels(panes)),
            )
            .children(problems.map(|it| self.panes.wrap(Pane::Problems, it)))
            .children(self.render_comment_popup(cx))
            .children(log)
            .child(self.render_status_bar(preview.as_ref(), cx))
    }
}

/// The parts of the window.
impl Workspace {
    /// The file tree of the open folder, which takes files dropped on it.
    fn render_files_pane(&self, folder: PathBuf, cx: &mut Context<Self>) -> AnyElement {
        let target = folder.clone();
        div()
            .id("files")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keys = &event.keystroke;
                if keys.key != "enter" || keys.modifiers.modified() {
                    return;
                }
                let files = this.files.read(cx);
                let chosen = files.selected_entry();
                let file = chosen.filter(|it| !it.is_folder()).map(path_of);
                cx.stop_propagation();
                if let Some(path) = file {
                    this.follow(None, window, cx);
                    this.open_path(&path, window, cx);
                } else {
                    // The tree folds and unfolds with this.
                    window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
                }
            }))
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().muted))
            .on_drop(cx.listener(move |this, files: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.copy_files(files, target.clone(), cx);
            }))
            // To the top of the project.
            .drag_over::<DraggedFile>(|style, _, _, cx| style.bg(cx.theme().muted))
            .on_drop(cx.listener(move |this, file: &DraggedFile, window, cx| {
                cx.stop_propagation();
                if let Some(folder) = this.folder.clone() {
                    this.move_into_folder(&file.0, &folder, window, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_folder_title(&folder, cx))
            .child(div().flex_1().min_h_0().child(self.render_files(cx)))
            .into_any_element()
    }

    /// What the text pane shows without a document: the start page, or a
    /// hint.
    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_col()
            .gap_4()
            .text_color(cx.theme().muted_foreground)
            .map(|page| {
                if self.is_start_page() {
                    let turns = self.start.turns;
                    let typewriter = self.start.typewriter;
                    let ink = hsla(0.07, 0.4, 0.2, 1.);
                    let page = page
                        .gap_8()
                        .when(typewriter, |page| {
                            page.bg(hsla(0.11, 0.45, 0.88, 1.))
                                .text_color(ink)
                                .font_family(cx.theme().mono_font_family.clone())
                        })
                        .child(
                            div()
                                .id("start-logo")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start.click();
                                    cx.notify();
                                }))
                                .child(turning_logo(
                                    Mood::Calm,
                                    px(128.),
                                    turns,
                                    typewriter.then_some(ink),
                                    cx,
                                )),
                        )
                        .when_some(start::day_note(start::today()), |page, note| {
                            page.child(note)
                        })
                        .when(typewriter, |page| {
                            page.child(tr!("Clack, clack… ding! Escape brings back this century."))
                        });
                    let other = cx.global::<Settings>().new_documents.other();
                    page.child(
                        Button::new("start")
                            .primary()
                            .label(tr!("New document"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_document(window, cx);
                            })),
                    )
                    .child(
                        Button::new("start-other")
                            .ghost()
                            .small()
                            .label(match other {
                                NewDocuments::Typst => tr!("Or in Typst"),
                                NewDocuments::Latex => tr!("Or in LaTeX"),
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.new_document_in(other, window, cx);
                            })),
                    )
                    .children(self.render_recent(cx))
                } else {
                    page.child(logo(Mood::Calm, px(72.), cx))
                        .child(tr!("Open a file to start writing."))
                }
            })
            .into_any_element()
    }

    /// The files and the outline, the text, and the preview.
    fn render_panes(&self, preview: Option<Entity<Preview>>, cx: &mut Context<Self>) -> AnyElement {
        let editor = self
            .active_document()
            .map(|document| document.read(cx).editor.clone());
        let viewer = self.shown_viewer().cloned();
        let files = self
            .folder
            .clone()
            .map(|folder| self.render_files_pane(folder, cx));
        let has_outline = !self.tabs.documents.is_empty() && !cx.global::<Settings>().hide_outline;
        let part = |pane, content: AnyElement| self.panes.wrap(pane, content).size_full();
        let outline = self.panes.wrap(Pane::Outline, self.outline.clone());
        let outline = outline.size_full();
        let files = files.map(|files| {
            let files = self.panes.wrap(Pane::Files, files).size_full();
            if !has_outline {
                return files.into_any_element();
            }
            v_resizable("files-and-outline")
                .child(resizable_panel().child(files))
                .child(resizable_panel().child(outline))
                .into_any_element()
        });
        let empty = self.render_empty(cx);
        // Nested, so that the files keep their width when a preview comes or
        // goes.
        h_resizable(if files.is_some() {
            "files-and-text"
        } else {
            "only-text"
        })
        .when_some(files, |panes, files| {
            panes.child(resizable_panel().size(px(220.)).child(files))
        })
        .child(
            resizable_panel().child(
                // Separate names, so that a new preview gets
                // half of the space.
                h_resizable(if preview.is_some() {
                    "text-and-preview"
                } else {
                    "text"
                })
                .child(
                    resizable_panel().child(part(
                        Pane::Text,
                        match editor {
                            Some(editor) => div()
                                .size_full()
                                // Whoever does something here wants to stay here.
                                .capture_key_down(cx.listener(|this, _, window, cx| {
                                    this.follow(None, window, cx);
                                }))
                                .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                                    this.follow(None, window, cx);
                                }))
                                .on_scroll(cx.listener(|this, _, window, cx| {
                                    this.follow(None, window, cx);
                                }))
                                .child(editor)
                                .into_any_element(),
                            None => match viewer {
                                Some(viewer) => viewer.into_any_element(),
                                None => empty.into_any_element(),
                            },
                        },
                    )),
                )
                .when_some(preview, |panes, preview| {
                    panes.child(
                        resizable_panel().child(part(Pane::Preview, preview.into_any_element())),
                    )
                }),
            ),
        )
        .into_any_element()
    }

    /// The panels beside the panes: comments, Git and the two chats.
    fn render_side_panels(&self, panes: AnyElement) -> AnyElement {
        let part = |pane, content: AnyElement| self.panes.wrap(pane, content).size_full();
        let chat = self.chats.clone().filter(|_| self.chat_is_shown);
        let session_chat = self.shown_talk();
        let comments = self.comments.panel.clone();
        let git = self.git.clone();
        // A name for each set of panels, which have their own sizes.
        h_resizable(SharedString::from(format!(
            "window-{}-{}-{}-{}",
            comments.is_some(),
            git.is_some(),
            chat.is_some(),
            session_chat.is_some()
        )))
        .child(resizable_panel().child(panes))
        .when_some(comments, |window, comments| {
            window.child(
                resizable_panel()
                    .size(px(300.))
                    .child(part(Pane::Comments, comments.into_any_element())),
            )
        })
        .when_some(git, |window, git| {
            window.child(
                resizable_panel()
                    .size(px(300.))
                    .child(part(Pane::Git, git.into_any_element())),
            )
        })
        .when_some(chat, |window, chat| {
            window.child(
                resizable_panel()
                    .size(px(380.))
                    .child(part(Pane::Chat, chat.into_any_element())),
            )
        })
        .when_some(session_chat, |window, chat| {
            window.child(
                resizable_panel()
                    .size(px(280.))
                    .child(part(Pane::SessionChat, chat.into_any_element())),
            )
        })
        .into_any_element()
    }

    /// The bar at the bottom: the mood, what is going on, and what Ream
    /// offers.
    fn render_status_bar(
        &self,
        preview: Option<&Entity<Preview>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let has_log = preview.is_some_and(|it| it.read(cx).log.is_some());
        let log_button = has_log.then(|| {
            Button::new("show-log")
                .ghost()
                .xsmall()
                .selected(self.show_log)
                .label(tr!("Log"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_log = !this.show_log;
                    cx.notify();
                }))
        });
        let status = if let (true, Some(count)) = (self.status.is_empty(), self.restored) {
            tr!(
                "Ream closed unexpectedly. Restored unsaved changes: {count}",
                count = count
            )
            .into()
        } else if self.status.is_empty() {
            preview.map_or_else(Default::default, |it| it.read(cx).status.clone())
        } else {
            self.status.clone()
        };
        let mood = self.mood(cx);
        let zoom = preview.map(|it| render_zoom(it, cx));
        let border = cx.theme().border;
        div()
            .h(px(26.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .border_t_1()
            .border_color(border)
            .gap_2()
            .text_sm()
            .child(
                div()
                    .id("mood")
                    .child(logo(mood, px(14.), cx))
                    .tooltip(move |window, cx| Tooltip::new(mood.describe()).build(window, cx)),
            )
            .child(
                LiveRegion::new("status", status)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .children(self.render_edit_here(cx))
            .children(self.render_crash_offer(cx))
            .children(self.render_update_offer(cx))
            .children(self.render_vim(cx))
            .children(self.render_insert(cx))
            .children(self.render_version_offer(cx))
            .children(self.render_latex_offer(cx))
            .children(self.render_server_offer(cx))
            .children(self.render_dictionary_offer(cx))
            .children(self.render_count(cx))
            .children(self.render_following(cx))
            .children(self.render_faces(cx))
            .children(self.render_people(cx))
            .children(self.render_sealed(cx))
            .children(self.render_session_chat_button(cx))
            .children(log_button)
            .children(zoom)
    }

    /// What the commands of the menus and keys do.
    fn on_actions(&self, root: gpui_kit::Div, cx: &mut Context<Self>) -> gpui_kit::Div {
        root.on_action(cx.listener(|this, _: &Save, window, cx| {
            if let Some(document) = this.active_document().cloned() {
                this.save(document, window, cx).detach();
            }
        }))
        .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
            this.ask_for_path(false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
            this.ask_for_path(true, window, cx);
        }))
        .on_action(
            cx.listener(|this, action: &recent::OpenRecent, window, cx| {
                this.open_recent(action.folder.clone(), window, cx);
            }),
        )
        .on_action(cx.listener(|this, _: &recent::ClearRecent, _, cx| {
            this.clear_recent(cx);
        }))
        .on_action(after_menu(cx, |this, _: &NextPart, window, cx| {
            this.go_to_pane(false, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &PreviousPart, window, cx| {
            this.go_to_pane(true, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowCommands, window, cx| {
            this.pick_command(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowSettings, window, cx| {
            this.open_preferences(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ToggleGit, window, cx| {
            this.toggle_git(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ExportPng, window, cx| {
            this.export_pictures(pictures::Format::Png, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ExportSvg, window, cx| {
            this.export_pictures(pictures::Format::Svg, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ExportPdf, window, cx| {
            this.export_pdf(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &Print, window, cx| {
            this.print(window, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowInPreview, _, cx| this.show_in_preview(cx)))
        .on_action(after_menu(cx, |this, _: &SaveAndClose, window, cx| {
            this.save_and_close(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &CloseTab, window, cx| {
            if !this.close_shown_viewer(window, cx) {
                this.close_tab(this.tabs.active, window, cx);
            }
        }))
        .on_action(after_menu(cx, |this, _: &Quit, window, cx| {
            if this.may_close(window, cx) {
                window.remove_window();
            }
        }))
        .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_preview(ZOOM_STEP, cx)))
        .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
            this.zoom_preview(1. / ZOOM_STEP, cx);
        }))
        .on_action(cx.listener(|this, _: &FitPreview, _, cx| {
            if let Some(viewer) = this.shown_viewer() {
                viewer.update(cx, |viewer, cx| viewer.fit(cx));
            } else if let Some(preview) = this.active_preview(cx) {
                preview.update(cx, |preview, cx| preview.fit(cx));
            }
        }))
        .on_action(after_menu(cx, |this, _: &NewFromTemplate, window, cx| {
            this.pick_template(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &NewDocument, window, cx| {
            this.new_document(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &NewTypstDocument, window, cx| {
            this.new_document_in(NewDocuments::Typst, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &NewLatexDocument, window, cx| {
            this.new_document_in(NewDocuments::Latex, window, cx);
        }))
        .on_action(cx.listener(|this, _: &SaveAs, window, cx| {
            if let Some(document) = this.active_document().cloned() {
                this.save_at(document, true, window, cx).detach();
            }
        }))
        .on_action(cx.listener(|this, _: &ToggleAutosave, _, cx| this.toggle_autosave(cx)))
        .on_action(cx.listener(|this, _: &ToggleLog, _, cx| {
            this.show_log = !this.show_log;
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &BuildNow, window, cx| this.build_now(window, cx)))
        .on_action(after_menu(cx, |_, _: &ShowAgents, window, cx| {
            tools::open_agents(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowSharing, window, cx| {
            this.open_sharing(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowHistory, window, cx| {
            this.open_history(window, cx);
        }))
        .on_action(|_: &ShowGuide, _, cx| cx.open_url(GUIDE))
        .on_action(|_: &ReportProblem, _, cx| cx.open_url(ISSUES))
        .on_action(cx.listener(|this, _: &ExportBackup, window, cx| {
            this.export_backup(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ToggleSessionChat, window, cx| {
            this.toggle_session_chat(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ToggleComments, window, cx| {
            this.toggle_comments(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &AddComment, window, cx| {
            this.start_comment(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &EditIncluded, window, cx| {
            this.edit_here(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &GoToLine, window, cx| {
            this.ask_for_line(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &GoToHeading, window, cx| {
            this.pick_heading(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &NewSource, window, cx| {
            this.ask_for_new_source(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertCitation, window, cx| {
            this.pick_source(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &CiteFromZotero, window, cx| {
            this.pick_from_zotero(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ImportSources, window, cx| {
            this.ask_for_sources(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertSymbol, window, cx| {
            this.pick_symbol(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertTable, window, cx| {
            this.ask_for_table(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertDiagram, window, cx| {
            this.ask_for_diagram(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertFigure, window, cx| {
            this.ask_for_figure(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertPlot, window, cx| {
            this.ask_for_plot(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertListing, window, cx| {
            this.ask_for_listing(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &Present, window, cx| {
            this.present(Mode::Talk, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &Rehearse, window, cx| {
            this.present(Mode::Rehearsal, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertSlides, window, cx| {
            this.ask_for_slides(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &DesignPages, window, cx| {
            this.ask_for_page_design(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertEquation, window, cx| {
            this.ask_for_equation(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &InsertReference, window, cx| {
            this.pick_label(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &Format, window, cx| {
            this.format_document(window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextMistake, window, cx| {
            let document = this.active_document();
            let Some(editor) = document.map(|it| it.read(cx).editor.clone()) else {
                return;
            };
            if !editor.update(cx, |it, cx| it.go_to_mistake(window, cx)) {
                this.status = tr!("No mistakes found").into();
                cx.notify();
            }
        }))
        .on_action(after_menu(cx, |this, _: &ShowSpelling, window, cx| {
            spelling::open_dialog(this.outline.read(cx).stated, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &Rename, window, cx| {
            this.ask_for_new_name(window, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleOutline, _, cx| this.toggle_outline(cx)))
        .on_action(after_menu(cx, |this, _: &NextTab, window, cx| {
            this.switch_tab(true, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &PreviousTab, window, cx| {
            this.switch_tab(false, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &NextProblem, window, cx| {
            this.go_to_problem(true, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &PreviousProblem, window, cx| {
            this.go_to_problem(false, window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowPackages, window, cx| {
            this.open_packages(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowFonts, window, cx| {
            this.open_fonts(window, cx);
        }))
        .on_action(after_menu(cx, |_, _: &ShowPrograms, window, cx| {
            tools::open_dialog(window, cx);
        }))
        .on_action(after_menu(cx, |this, _: &ShowVersions, window, cx| {
            if let Some(folder) = this.folder.clone() {
                tools::open_versions(folder, window, cx);
            }
        }))
        .on_action(|_: &FollowSystem, window, cx| {
            set_appearance(Appearance::System, window, cx);
        })
        .on_action(|_: &LightMode, window, cx| set_appearance(Appearance::Light, window, cx))
        .on_action(|_: &DarkMode, window, cx| set_appearance(Appearance::Dark, window, cx))
        .on_action(|_: &ToggleDimPages, window, cx| toggle_dim_pages(window, cx))
        .on_action(|_: &ToggleAppearance, window, cx| toggle_appearance(window, cx))
        .on_action(after_menu(cx, |this, _: &ToggleChat, window, cx| {
            this.toggle_chat(window, cx);
        }))
    }
}

/// The same in the text and beside it, in both modes.
pub fn comment_color() -> Hsla {
    hsla(0.12, 0.9, 0.5, 1.)
}

/// The user guide, as GitHub shows it.
const GUIDE: &str = "https://github.com/t1sk3/ream/blob/HEAD/docs/guide.md";
const ISSUES: &str = "https://github.com/t1sk3/ream/issues/new";

/// How much a press of a button enlarges the preview.
const ZOOM_STEP: f32 = 1.15;

fn render_zoom(preview: &Entity<Preview>, cx: &App) -> impl IntoElement + use<> {
    let button = |id, label: SharedString, tooltip: &'static str| {
        Button::new(id)
            .ghost()
            .xsmall()
            .label(label)
            .tooltip(tooltip)
            .accessibility_label(tooltip)
    };
    let percent = tr!(
        "{percent}%",
        percent = ream_i18n::decimal(f64::from(preview.read(cx).zoom()), 0)
    );
    let act = |change: fn(&mut Preview, &mut Context<Preview>)| {
        let preview = preview.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| preview.update(cx, change)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .child(
            button("zoom-out", "−".into(), tr!("Make the preview smaller"))
                .on_click(act(|it, cx| it.zoom_by(1. / ZOOM_STEP, None, cx))),
        )
        .child(
            button(
                "zoom-fit",
                percent.into(),
                tr!("Fit the preview to its pane"),
            )
            .selected(preview.read(cx).fits())
            .on_click(act(Preview::fit)),
        )
        .child(
            button("zoom-in", "+".into(), tr!("Make the preview larger"))
                .on_click(act(|it, cx| it.zoom_by(ZOOM_STEP, None, cx))),
        )
}

#[cfg(test)]
mod tests;

/// Whether a folder or file belongs to a project that others could change:
/// one that was in a session, on a server or in a shared folder, or that is
/// in the folder for joined projects.
fn is_from_others(path: &Path, cx: &App) -> bool {
    let settings = cx.global::<Settings>();
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let is_in =
        |it: &Path| path.starts_with(it) || it.canonicalize().is_ok_and(|it| path.starts_with(it));
    settings.from_others.iter().any(|it| is_in(it))
        || settings.server_projects.iter().any(|it| is_in(&it.folder))
        || settings.sealed.iter().any(|it| is_in(&it.folder))
        || is_in(&crate::session::default_folder())
        || path
            .ancestors()
            .any(|it| ream_collab::was_in_session(&crate::session::store(), it))
}

/// How far updating Ream is.
#[derive(Debug, Clone)]
enum Updating {
    Downloading,
    /// In place; it starts when Ream quits.
    Ready,
    Failed(SharedString),
}

/// What starts the new version once Ream has quit.
pub struct RestartWith(pub Mutex<Option<Then>>);

impl Global for RestartWith {}
