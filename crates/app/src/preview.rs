use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::access::Reachable as _;
use anyhow::{Result, bail};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use gpui_kit::{
    App, AppContext as _, Context, EventEmitter, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, PinchEvent, Pixels, Point,
    Render, RenderImage, Role, ScrollEvent, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, black, canvas,
    component::ActiveTheme as _, div, img, px, rgba, white,
};
use ream_toolchain::{Tool, Version, Versions};
use ream_typeset::{
    Output, Place, Problem, Spot, Target,
    latex::{self, Cancel, Engine, Trust},
    pdf::{Document, PageImage},
    typst, typst_program,
};

use crate::{languages::language_of, settings::Settings, tools::Tools};

mod layout;

use layout::{FULL_SIZE, LIMITS, Layout};

/// A page at a high zoom is drawn less sharply than this, to bound memory.
const MAX_PIXELS: f32 = 24e6;

/// The user wants to see the source of something in the preview.
pub struct OpenSource(pub Place);

impl EventEmitter<OpenSource> for Preview {}

#[derive(Clone)]
enum Compiler {
    /// Fast enough to run on every change.
    Typst(Arc<Mutex<typst::Compiler>>),
    /// Runs on the saved files.
    Latex(Arc<latex::Builder>),
    /// A version of Typst that the project asks for. Runs on the saved files.
    OtherTypst(Arc<typst_program::Builder>, Version),
}

impl Compiler {
    fn new(project: &Path, main: &Path, versions: &Versions) -> Result<Self> {
        if language_of(main) != "typst" {
            let builder = if crate::document::is_untitled(main) {
                latex::Builder::unsaved(main)?
            } else {
                latex::Builder::new(project, main)?
            };
            return Ok(Self::Latex(Arc::new(builder)));
        }
        match versions.get(Tool::Typst) {
            Some(version) if version.to_string() != Tool::Typst.version() => {
                let builder = typst_program::Builder::new(project, main)?;
                Ok(Self::OtherTypst(Arc::new(builder), version.clone()))
            }
            _ => {
                let compiler = typst::Compiler::new(project, main)?;
                Ok(Self::Typst(Arc::new(Mutex::new(compiler))))
            }
        }
    }
}

const NO_JUMPS: &str = "only the Typst that is part of Ream knows where text ended up";

/// A compiler with the program it needs.
enum Job {
    Typst(Arc<Mutex<typst::Compiler>>),
    Latex(Arc<latex::Builder>, Engine),
    OtherTypst(Arc<typst_program::Builder>, PathBuf),
}

/// Only pages near the visible part have an image.
#[derive(Default)]
struct Page {
    image: Option<Arc<RenderImage>>,
    /// The build and scale that the image is from.
    drawn: Option<(u64, f32)>,
}

/// The rendered pages of one main file and what its compiler said.
pub struct Preview {
    project: PathBuf,
    /// Folder that the files in [`Self::problems`] are relative to.
    folder: PathBuf,
    main: PathBuf,
    /// What the project asks for.
    versions: Versions,
    compiler: Compiler,
    pages: Vec<Page>,
    layout: Layout,
    /// Keeps the widest page as wide as the pane.
    fits: bool,
    document: Option<Arc<Document>>,
    /// Tells images of different builds apart.
    build: u64,
    drawing: Option<Task<()>>,
    /// The document the pages show.
    pub pdf: Option<Arc<Vec<u8>>>,
    /// Lines of the raw LaTeX log.
    pub log: Option<Rc<Vec<SharedString>>>,
    /// What Biber or BibTeX wrote, and what the programs printed.
    pub bibliography: Option<String>,
    pub console: Option<String>,
    pub problems: Vec<Problem>,
    pub status: SharedString,
    /// A build has been running for longer than a moment.
    pub is_busy: bool,
    scroll: ScrollHandle,
    /// Points out where a jump went.
    marker: Option<Spot>,
    jump: Task<()>,
    task: Task<()>,
    cancel: Cancel,
    /// Who waits for the end of the current build.
    waiting: Vec<oneshot::Sender<()>>,
}

/// Whether a file of this name can be compiled on its own.
pub fn can_compile(path: &Path) -> bool {
    let extension = path.extension().and_then(|it| it.to_str());
    matches!(extension, Some("typ" | "tex" | "ltx"))
}

impl Preview {
    /// `root` is the project folder; Typst files may use anything inside it.
    pub fn new(root: Option<&Path>, main: &Path, versions: &Versions) -> Result<Self> {
        let parent = main.parent().unwrap_or(Path::new("/"));
        let project = root.filter(|root| main.starts_with(root)).unwrap_or(parent);
        let compiler = Compiler::new(project, main, versions)?;
        // LaTeX runs in the folder of the main file.
        let folder = if language_of(main) == "typst" {
            project
        } else {
            parent
        };
        Ok(Self {
            project: project.to_path_buf(),
            folder: folder.to_path_buf(),
            main: main.to_path_buf(),
            versions: versions.clone(),
            compiler,
            pages: Vec::new(),
            layout: Layout {
                zoom: FULL_SIZE,
                ..Layout::default()
            },
            fits: true,
            document: None,
            build: 0,
            drawing: None,
            pdf: None,
            log: None,
            bibliography: None,
            console: None,
            problems: Vec::new(),
            status: "".into(),
            is_busy: false,
            scroll: ScrollHandle::new(),
            marker: None,
            jump: Task::ready(()),
            task: Task::ready(()),
            cancel: Cancel::default(),
            waiting: Vec::new(),
        })
    }

    /// Uses the versions that the project asks for from the next build on.
    pub fn use_versions(&mut self, versions: &Versions) {
        if self.versions == *versions {
            return;
        }
        match Compiler::new(&self.project, &self.main, versions) {
            Ok(compiler) => self.compiler = compiler,
            Err(error) => {
                self.status = tr!(
                    "Preview failed: {error}",
                    error = crate::problem::explain(&error)
                )
                .into()
            }
        }
        self.versions = versions.clone();
    }

    fn job(&self, cx: &App) -> Result<Job> {
        let tools = Tools::shared(cx).read(cx);
        Ok(match &self.compiler {
            Compiler::Typst(compiler) => Job::Typst(compiler.clone()),
            Compiler::Latex(builder) => {
                Job::Latex(builder.clone(), tools.latex_engine(&self.versions)?)
            }
            Compiler::OtherTypst(builder, version) => {
                Job::OtherTypst(builder.clone(), tools.version(Tool::Typst, version)?)
            }
        })
    }

    /// Whether to recompile on every change instead of on saving. A LaTeX
    /// text without a file cannot be saved first.
    pub fn is_live(&self) -> bool {
        match &self.compiler {
            Compiler::Typst(_) => true,
            Compiler::Latex(builder) => builder.is_unsaved(),
            Compiler::OtherTypst(..) => false,
        }
    }

    /// Fast enough to build at every pause in typing.
    fn is_quick(&self) -> bool {
        matches!(self.compiler, Compiler::Typst(_))
    }

    pub fn main(&self) -> &Path {
        &self.main
    }

    pub fn path_of(&self, place: &Place) -> PathBuf {
        self.folder.join(&place.file)
    }

    /// Scrolls to where the text at a caret ended up.
    pub fn show_text_at(
        &mut self,
        file: PathBuf,
        (offset, line): (usize, usize),
        cx: &mut Context<Self>,
    ) {
        let compiler = self.compiler.clone();
        self.jump = cx.spawn(async move |this, cx| {
            let spot = cx.background_spawn(async move {
                match compiler {
                    Compiler::Typst(compiler) => {
                        let compiler = compiler.lock().expect("compiler lock");
                        Ok(compiler.spot_of(&file, offset))
                    }
                    Compiler::Latex(builder) => builder.spot_of(&file, line),
                    Compiler::OtherTypst(..) => bail!(NO_JUMPS),
                }
            });
            let spot = spot.await;
            this.update(cx, |this, cx| match spot {
                Ok(Some(spot)) => this.show(spot, cx),
                Ok(None) => this.report(tr!("This text is not in the preview"), cx),
                Err(error) => this.report(
                    tr!(
                        "Cannot jump: {error}",
                        error = crate::problem::explain(&error)
                    ),
                    cx,
                ),
            })
            .ok();
        });
    }

    /// Goes where a point on a page leads: to its source or along its link.
    fn follow(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let origin = self.scroll.bounds().origin + self.scroll.offset();
        let position = position - origin;
        let (page, (x, y)) = self.layout.locate((position.x.into(), position.y.into()));
        let spot = Spot { page, x, y };
        let compiler = self.compiler.clone();
        self.jump = cx.spawn(async move |this, cx| {
            let target = cx.background_spawn(async move {
                match compiler {
                    Compiler::Typst(compiler) => {
                        let compiler = compiler.lock().expect("compiler lock");
                        Ok(compiler.target_at(spot))
                    }
                    Compiler::Latex(builder) => builder.target_at(spot),
                    Compiler::OtherTypst(..) => bail!(NO_JUMPS),
                }
            });
            let target = target.await;
            this.update(cx, |this, cx| match target {
                Ok(Some(Target::Source(place))) => cx.emit(OpenSource(place)),
                Ok(Some(Target::Spot(spot))) => this.show(spot, cx),
                // A shared document must not start other programs.
                Ok(Some(Target::Url(url))) if is_web_address(&url) => cx.open_url(&url),
                Ok(_) => {}
                Err(error) => this.report(
                    tr!(
                        "Cannot jump: {error}",
                        error = crate::problem::explain(&error)
                    ),
                    cx,
                ),
            })
            .ok();
        });
    }

    fn report(&mut self, status: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = status.into();
        cx.notify();
    }

    pub fn document(&self) -> Option<Arc<Document>> {
        self.document.clone()
    }

    /// Percent of the size on paper.
    pub fn zoom(&self) -> f32 {
        self.layout.zoom / FULL_SIZE * 100.
    }

    pub fn fits(&self) -> bool {
        self.fits
    }

    /// Keeps what is at `around`, a place in the window, or else in the middle
    /// of the pane where it is.
    pub fn zoom_by(&mut self, factor: f32, around: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let bounds = self.scroll.bounds();
        let around = around.unwrap_or(bounds.center()) - bounds.origin;
        let zoom = (self.layout.zoom * factor).clamp(*LIMITS.start(), *LIMITS.end());
        self.fits = false;
        self.change_layout(around, cx, |layout| layout.zoom = zoom);
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.fits = true;
        self.change_layout(Point::default(), cx, |_| {});
    }

    /// Follows the width of the pane.
    fn fit_into(&mut self, width: f32, cx: &mut Context<Self>) {
        if (self.layout.pane_width - width).abs() > 0.5 {
            self.change_layout(Point::default(), cx, |layout| layout.pane_width = width);
        }
    }

    /// What is at `fixed`, a place in the pane, stays there.
    fn change_layout(
        &mut self,
        fixed: Point<Pixels>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Layout),
    ) {
        let offset = self.scroll.offset();
        let position = fixed - offset;
        let (page, point) = self.layout.locate((position.x.into(), position.y.into()));
        change(&mut self.layout);
        if self.fits {
            self.layout.zoom = self.layout.fitting_zoom();
        }
        let (x, y) = self.layout.position_of(page, point);
        // The very top stays the very top, with the space above the page.
        let y = if offset.y == px(0.) && fixed.y == px(0.) {
            0.
        } else {
            y
        };
        let moved = fixed - Point::new(px(x), px(y));
        let zero = px(0.);
        self.scroll
            .set_offset(Point::new(moved.x.min(zero), moved.y.min(zero)));
        cx.notify();
    }

    /// Shows a new build. Old images stay until the new ones are drawn.
    fn replace_document(&mut self, document: Document, cx: &mut Context<Self>) {
        self.layout.pages = document.page_sizes();
        self.document = Some(Arc::new(document));
        self.build += 1;
        let count = self.layout.pages.len();
        for old in self.pages.drain(count.min(self.pages.len())..) {
            if let Some(image) = old.image {
                cx.drop_image(image, None);
            }
        }
        self.pages.resize_with(count, Page::default);
        if self.fits {
            self.layout.zoom = self.layout.fitting_zoom();
        }
    }

    /// Draws the next page that is needed, if any, in the background. Then the
    /// preview renders again, which starts the next one.
    fn render_pages(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pane = f32::from(self.scroll.bounds().size.height);
        let Some(document) = self.document.clone().filter(|_| pane > 0.) else {
            return;
        };
        let top = -f32::from(self.scroll.offset().y);
        let near = self.layout.between(top - pane, top + 2. * pane);
        for (index, page) in self.pages.iter_mut().enumerate() {
            if !near.contains(&index)
                && let Some(image) = page.image.take()
            {
                page.drawn = None;
                // This frame may still be on screen.
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        }
        if self.drawing.is_some() {
            return;
        }
        let build = self.build;
        let scale = window.scale_factor() * self.layout.zoom;
        let scale_of = |page: usize| {
            let (width, height) = self.layout.pages[page];
            scale.min((MAX_PIXELS / (width * height).max(1.)).sqrt())
        };
        let mut wanted = self.layout.between(top, top + pane);
        wanted.extend(near);
        let next = wanted
            .into_iter()
            .map(|page| (page, scale_of(page)))
            .find(|&(page, scale)| self.pages[page].drawn != Some((build, scale)));
        let Some((page, scale)) = next else { return };
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let image = cx
                .background_spawn(async move { document.render(page, scale).map(to_image) })
                .await;
            this.update(cx, |this, cx| {
                this.drawing = None;
                // A newer build may have fewer pages.
                if let Some(slot) = this.pages.get_mut(page) {
                    slot.drawn = Some((build, scale));
                    if let Some(old) = std::mem::replace(&mut slot.image, image) {
                        cx.drop_image(old, None);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if keys.modifiers.modified() {
            return;
        }
        let page = f32::from(self.scroll.bounds().size.height) * 0.9;
        let end = f32::from(self.scroll.max_offset().y).max(0.);
        let top = -f32::from(self.scroll.offset().y);
        let top = match keys.key.as_str() {
            "up" => top - 60.,
            "down" => top + 60.,
            "pageup" => top - page,
            "pagedown" | "space" => top + page,
            "home" => 0.,
            "end" => end,
            _ => return,
        };
        cx.stop_propagation();
        let top = px(-top.clamp(0., end));
        self.scroll
            .set_offset(Point::new(self.scroll.offset().x, top));
        cx.notify();
    }

    pub fn show(&mut self, spot: Spot, cx: &mut Context<Self>) {
        let third = f32::from(self.scroll.bounds().size.height) / 3.;
        let y = self.layout.position_of(spot.page, (0., spot.y)).1 - third;
        let y = y.clamp(0., f32::from(self.scroll.max_offset().y).max(0.));
        self.scroll
            .set_offset(Point::new(self.scroll.offset().x, px(-y)));
        self.marker = Some(spot);
        cx.notify();
        self.jump = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            this.update(cx, |this, cx| {
                this.marker = None;
                cx.notify();
            })
            .ok();
        });
    }

    /// The page with the mark of the last jump, from 0.
    #[cfg(test)]
    pub fn marker_page(&self) -> Option<usize> {
        self.marker.as_ref().map(|it| it.page)
    }

    /// Resolves after the build that runs or is about to start. Fails if the
    /// preview is closed before.
    pub fn next_build(&mut self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        self.waiting.push(sender);
        receiver
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Makes the next build run LaTeX even if no file changed.
    pub fn must_run(&self) {
        if let Compiler::Latex(builder) = &self.compiler {
            builder.must_run();
        }
    }

    /// Compiles in the background with the unsaved text of `open` files. A
    /// newer build replaces an older one, whose result is dropped.
    pub fn refresh(&mut self, open: Vec<(PathBuf, String)>, trust: Trust, cx: &mut Context<Self>) {
        // Typst never runs programs.
        let trust = match &self.compiler {
            Compiler::Latex(builder) => {
                builder.set_trust(trust);
                trust
            }
            _ => Trust::default(),
        };
        let allowed = allowed(trust);
        self.cancel.cancel();
        self.cancel = Cancel::default();
        let cancel = self.cancel.clone();
        let live = self.is_live();
        let quick = self.is_quick();
        let job = self.job(cx);
        if !quick {
            self.status = match &job {
                Ok(Job::Latex(_, Engine::Tectonic { .. })) if self.pages.is_empty() => tr!(
                    "Building… Tectonic downloads missing packages, so the first time takes minutes"
                )
                .into(),
                _ => tr!("Building…").into(),
            };
            cx.notify();
        }
        self.task = cx.spawn(async move |this, cx| {
            if live {
                // Wait until typing pauses: briefly for Typst, longer for
                // LaTeX, which starts over with every build.
                let pause = if quick { 60 } else { 700 };
                cx.background_executor()
                    .timer(Duration::from_millis(pause))
                    .await;
            }
            let start = Instant::now();
            let mut building = cx.background_spawn(async move { build(job?, &open, &cancel) });
            let result = loop {
                let pause = cx.background_executor().timer(Duration::from_millis(300));
                match select(building, pause).await {
                    Either::Left((result, _)) => break result,
                    Either::Right(((), rest)) => building = rest,
                }
                let mark = |this: &mut Self, cx: &mut Context<Self>| {
                    if !std::mem::replace(&mut this.is_busy, true) {
                        cx.notify();
                    }
                };
                this.update(cx, mark).ok();
                if let Some(package) = ream_typeset::downloading() {
                    let status = tr!("Downloading {package}…", package = package);
                    this.update(cx, |this, cx| this.report(status, cx)).ok();
                }
            };
            this.update(cx, |this, cx| {
                match result {
                    Ok(None) => return,
                    Ok(Some(Built {
                        document,
                        problems,
                        log,
                        bibliography,
                        console,
                    })) => {
                        // Keep the last good pages while the text has errors.
                        if let Some((pdf, document)) = document {
                            this.pdf = Some(pdf);
                            this.replace_document(document, cx);
                        }
                        this.log = log.map(|log| {
                            let lines = log.lines().map(|line| line.to_string().into());
                            Rc::new(lines.collect())
                        });
                        this.bibliography = bibliography;
                        this.console = console;
                        this.problems = problems;
                        let built = (!live).then(|| {
                            tr!(
                                "Built in {seconds} s",
                                seconds = ream_i18n::decimal(start.elapsed().as_secs_f64(), 1)
                            )
                        });
                        let parts = built.into_iter().chain(allowed.map(String::from));
                        this.status = parts.collect::<Vec<_>>().join(" · ").into();
                    }
                    Err(error) => {
                        this.status = tr!(
                            "Preview failed: {error}",
                            error = crate::problem::explain(&error)
                        )
                        .into()
                    }
                }
                this.is_busy = false;
                for waiting in this.waiting.drain(..) {
                    waiting.send(()).ok();
                }
                cx.notify();
            })
            .ok();
        });
    }
}

fn is_web_address(url: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|start| url.starts_with(start))
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Built {
    /// Missing if the text has errors.
    document: Option<(Arc<Vec<u8>>, Document)>,
    problems: Vec<Problem>,
    log: Option<String>,
    bibliography: Option<String>,
    console: Option<String>,
}

/// `None` if cancelled.
/// What the status bar says while a build may run programs.
fn allowed(trust: Trust) -> Option<&'static str> {
    match (trust.shell_escape, trust.latexmkrc) {
        (true, true) => Some(tr!("Shell escape and latexmkrc allowed")),
        (true, false) => Some(tr!("Shell escape allowed")),
        (false, true) => Some(tr!("latexmkrc allowed")),
        (false, false) => None,
    }
}

fn build(job: Job, open: &[(PathBuf, String)], cancel: &Cancel) -> Result<Option<Built>> {
    let output = match job {
        Job::Typst(compiler) => Some(compiler.lock().expect("compiler lock").compile(open)),
        Job::Latex(builder, engine) => builder.build_open(&engine, open, cancel)?,
        Job::OtherTypst(builder, program) => builder.build(&program, cancel)?,
    };
    let Some(Output {
        pdf,
        problems,
        log,
        bibliography,
        console,
    }) = output
    else {
        return Ok(None);
    };
    let document = pdf
        .map(|pdf| {
            let pdf = Arc::new(pdf);
            anyhow::Ok((pdf.clone(), Document::open(pdf)?))
        })
        .transpose()?;
    Ok(Some(Built {
        document,
        problems,
        log,
        bibliography,
        console,
    }))
}

/// A page as GPUI wants it, in BGRA.
pub fn to_image(page: PageImage) -> Arc<RenderImage> {
    let (width, height) = (page.width, page.height);
    let mut pixels = page.rgba;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer =
        image::RgbaImage::from_raw(width, height, pixels).expect("a page has four bytes per pixel");
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        buffer
    )]))
}

#[cfg(test)]
impl Preview {
    /// The zoom, how far down the pane shows, and which pages have images.
    pub fn view(&self) -> (f32, f32, Vec<usize>) {
        let pages = self.pages.iter().enumerate();
        let drawn = pages.filter(|(_, page)| page.image.is_some());
        let top = -f32::from(self.scroll.offset().y);
        (self.layout.zoom, top, drawn.map(|it| it.0).collect())
    }

    /// The page and point at the top of the pane.
    pub fn top_point(&self) -> (usize, f32) {
        let top = -f32::from(self.scroll.offset().y);
        let (page, (_, y)) = self.layout.locate((0., top));
        (page, y)
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_pages(window, cx);
        let dim = cx.theme().is_dark() && cx.global::<Settings>().dim_pages;
        let layout = &self.layout;
        let zoom = layout.zoom;
        let pages = self.pages.iter().enumerate().map(|(index, page)| {
            let marker = self.marker.filter(|spot| spot.page == index);
            let (width, height) = layout.pages[index];
            let (width, height) = (px(width * zoom), px(height * zoom));
            let image = page.image.clone();
            div()
                .id(("page", index))
                .role(Role::Image)
                .aria_label(format!("Page {}", index + 1))
                .absolute()
                .left(px(layout.left_of(index)))
                .top(px(layout.top_of(index)))
                .w(width)
                .h(height)
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if event.click_count == 2 || event.modifiers.secondary(cx) {
                            this.follow(event.position, cx);
                        }
                    }),
                )
                .bg(if dim { black() } else { white() })
                .children(image.map(|image| {
                    img(image)
                        .w(width)
                        .h(height)
                        .opacity(if dim { 0.7 } else { 1.0 })
                }))
                .children(marker.map(|spot| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px((spot.y - 12.) * zoom))
                        .h(px(16. * zoom))
                        .bg(rgba(0xffc80055))
                }))
        });
        let count = self.pages.len();
        // Covers everything, to get zoom gestures before they scroll.
        let content = div()
            .relative()
            .flex_none()
            .w(px(layout.width()))
            .h(px(layout.height()))
            .min_h_full()
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if !event.modifiers.secondary(cx) {
                    return;
                }
                cx.stop_propagation();
                let delta = event.delta.pixel_delta(window.line_height()).y;
                let factor = (f32::from(delta) / 500.).clamp(-0.5, 0.5).exp();
                this.zoom_by(factor, Some(event.position), cx);
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                cx.stop_propagation();
                this.zoom_by(1. + event.delta.max(-0.5), Some(event.position), cx);
            }))
            .children(pages);
        let this = cx.weak_entity();
        let measure = canvas(
            move |bounds, _, cx| {
                // Not while drawing.
                cx.defer(move |cx| {
                    this.update(cx, |this, cx| this.fit_into(bounds.size.width.into(), cx))
                        .ok();
                });
            },
            |_, (), _, _| {},
        );
        div()
            .relative()
            .size_full()
            .bg(cx.theme().muted)
            .child(measure.absolute().size_full())
            .child(
                div()
                    .id("preview")
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .reachable(Role::Document, format!("Preview, pages: {count}"), cx)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(content),
            )
    }
}
