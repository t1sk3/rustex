//! Showing slides: the audience sees the slide, full screen; the speaker
//! sees it too, with the next one, the notes, the time and a strip of
//! slides to jump to. With two screens each gets one; with one, S switches
//! between the two views. A rehearsal shows the speaker's view in a window
//! and counts the time spent on each slide.

use std::{
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement as _,
    PlatformDisplay, Render, RenderImage, SharedString, Styled as _, StyledImage as _, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, img, px, rgb,
};
use ream_typeset::pdf::Document;

use crate::preview::to_image;

/// Slides before and after the current one in the speaker's strip.
const STRIP_AROUND: usize = 4;
/// Pixels of a slide in the strip.
const STRIP_WIDTH: f32 = 120.;

/// How the slides are given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// To an audience: the slides fill a screen.
    Talk,
    /// Alone: the speaker's view in a window, with the time of each slide.
    Rehearsal,
}

/// What a window of the player shows when it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Slides,
    Speaker,
}

/// How a window of the player opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placement {
    /// Full screen on a chosen screen, or on Ream's when none is chosen.
    FullScreen,
    /// As large as the screen allows, with its title bar.
    Maximized,
    /// A window of its own size, to be moved by hand.
    Window,
}

/// The windows for `screens` screens. Where the system cannot place a
/// window on a chosen screen (Wayland), the slides open in a window that the
/// speaker drags to the projector and makes full screen with F.
fn layout(mode: Mode, screens: usize, places: bool) -> Vec<(Role, Placement)> {
    match mode {
        Mode::Rehearsal => vec![(Role::Speaker, Placement::Window)],
        Mode::Talk if screens < 2 => vec![(Role::Slides, Placement::FullScreen)],
        Mode::Talk if places => vec![
            (Role::Slides, Placement::FullScreen),
            (Role::Speaker, Placement::Maximized),
        ],
        Mode::Talk => vec![
            (Role::Slides, Placement::Window),
            (Role::Speaker, Placement::Maximized),
        ],
    }
}

/// Whether gpui can open a window on a screen it is told. On Wayland the
/// compositor decides, and gpui 0.3 has no way to ask for an output.
fn places_windows(cx: &App) -> bool {
    cx.compositor_name() != "Wayland"
}

/// The pages and where the talk is.
pub struct Player {
    pdf: Arc<Document>,
    count: usize,
    page: usize,
    mode: Mode,
    /// For each page, the notes of its slide, when Ream made the slides.
    notes: Vec<String>,
    /// Nothing shows to the audience.
    is_black: bool,
    /// The two views have changed places.
    is_swapped: bool,
    started: Instant,
    /// When the current slide came up.
    shown_since: Instant,
    /// How long each slide was shown before, for a rehearsal.
    spent: Vec<Duration>,
    /// Digits typed to go to a slide with Enter.
    typed: String,
    /// Rendered pages, by page and width in pixels.
    images: HashMap<(usize, u32), Arc<RenderImage>>,
    windows: Vec<AnyWindowHandle>,
    /// The window with the slides, when it is on a screen that Ream chose.
    slides_window: Option<AnyWindowHandle>,
    _clock: Task<()>,
}

impl Player {
    fn new(pdf: Arc<Document>, notes: Vec<String>, mode: Mode, cx: &mut Context<Self>) -> Self {
        let count = pdf.page_sizes().len();
        // The clock in the speaker's view goes on.
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let now = Instant::now();
        Self {
            pdf,
            count,
            page: 0,
            mode,
            notes,
            is_black: false,
            is_swapped: false,
            started: now,
            shown_since: now,
            spent: vec![Duration::ZERO; count],
            typed: String::new(),
            images: HashMap::new(),
            windows: Vec::new(),
            slides_window: None,
            _clock: clock,
        }
    }

    fn go(&mut self, page: usize, cx: &mut Context<Self>) {
        let page = page.min(self.count.saturating_sub(1));
        if page != self.page {
            let now = Instant::now();
            if let Some(spent) = self.spent.get_mut(self.page) {
                *spent += now - self.shown_since;
            }
            self.shown_since = now;
        }
        self.page = page;
        self.is_black = false;
        self.typed.clear();
        cx.notify();
    }

    /// The time on slide `page`, with the current visit.
    fn time_on(&self, page: usize) -> Duration {
        let before = self.spent.get(page).copied().unwrap_or_default();
        if page == self.page {
            before + self.shown_since.elapsed()
        } else {
            before
        }
    }

    /// The page drawn about `width` pixels wide.
    fn image(&mut self, page: usize, width: f32) -> Option<Arc<RenderImage>> {
        // Steps of 200 pixels, so that a resize does not render it anew.
        let width = ((width / 200.).ceil() * 200.).clamp(200., 4000.) as u32;
        if let Some(image) = self.images.get(&(page, width)) {
            return Some(image.clone());
        }
        let (page_width, _) = *self.pdf.page_sizes().get(page)?;
        let scale = width as f32 / page_width.max(1.);
        let image = to_image(self.pdf.render(page, scale)?);
        // The strip shows nine small ones and the views two large ones.
        if self.images.len() > 60 {
            self.images.clear();
        }
        self.images.insert((page, width), image.clone());
        Some(image)
    }

    /// After the key that ends it, as its window is busy with the key.
    fn close(&mut self, cx: &mut App) {
        let windows = std::mem::take(&mut self.windows);
        cx.defer(move |cx| {
            for window in windows {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
        });
    }

    /// Opens the slides again, full screen on the next screen.
    fn next_screen(&mut self, this: Entity<Self>, cx: &mut App) {
        let Some(old) = self.slides_window else {
            return;
        };
        let displays = cx.displays();
        if displays.len() < 2 || !places_windows(cx) {
            return;
        }
        let now = old
            .update(cx, |_, window, cx| window.display(cx).map(|it| it.id()))
            .ok()
            .flatten();
        let at = displays.iter().position(|it| Some(it.id()) == now);
        let next = displays[at.map_or(0, |it| (it + 1) % displays.len())].clone();
        self.windows.retain(|it| *it != old);
        self.slides_window = None;
        cx.defer(move |cx| {
            old.update(cx, |_, window, _| window.remove_window()).ok();
            open(this, Role::Slides, Placement::FullScreen, Some(next), cx);
        });
    }

    fn key(&mut self, event: &KeyDownEvent, this: Entity<Self>, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key.len() == 1 && key.as_bytes()[0].is_ascii_digit() {
            self.typed.push_str(key);
            return cx.notify();
        }
        match key {
            "enter" if !self.typed.is_empty() => {
                let wanted = self.typed.parse::<usize>().unwrap_or(1);
                self.go(wanted.saturating_sub(1), cx);
            }
            "right" | "down" | "pagedown" | "space" | "enter" | "n" => self.go(self.page + 1, cx),
            "left" | "up" | "pageup" | "backspace" | "p" => {
                self.go(self.page.saturating_sub(1), cx)
            }
            "home" => self.go(0, cx),
            "end" => self.go(self.count, cx),
            "b" | "." => {
                self.is_black = !self.is_black;
                cx.notify();
            }
            "s" => {
                self.is_swapped = !self.is_swapped;
                cx.notify();
            }
            "d" => self.next_screen(this, cx),
            "r" => {
                let now = Instant::now();
                self.started = now;
                self.shown_since = now;
                self.spent = vec![Duration::ZERO; self.count];
                cx.notify();
            }
            "escape" | "q" => self.close(cx),
            _ => {
                if !self.typed.is_empty() {
                    self.typed.clear();
                    cx.notify();
                }
            }
        }
    }
}

/// A window of the player: the slide alone, or the speaker's view.
pub struct PlayerView {
    player: Entity<Player>,
    role: Role,
    focus: FocusHandle,
}

impl Focusable for PlayerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn time(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The pages in the strip around `page`.
fn strip(page: usize, count: usize) -> std::ops::Range<usize> {
    let shown = 2 * STRIP_AROUND + 1;
    let start = page
        .saturating_sub(STRIP_AROUND)
        .min(count.saturating_sub(shown));
    start..(start + shown).min(count)
}

impl PlayerView {
    fn shows_speaker(&self, cx: &App) -> bool {
        (self.role == Role::Speaker) != self.player.read(cx).is_swapped
    }

    fn slide(&self, page: usize, width: f32, cx: &mut Context<Self>) -> Option<gpui_kit::Img> {
        self.player
            .update(cx, |it, _| it.image(page, width))
            .map(|it| img(it).size_full().object_fit(ObjectFit::Contain))
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let speaker = self.shows_speaker(cx);
        let (page, count, is_black, notes, elapsed, mode, typed) = {
            let player = self.player.read(cx);
            (
                player.page,
                player.count,
                player.is_black,
                player.notes.get(player.page).cloned().unwrap_or_default(),
                player.started.elapsed(),
                player.mode,
                player.typed.clone(),
            )
        };
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .bg(rgb(0x000000))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "f" {
                    window.toggle_fullscreen();
                    return cx.notify();
                }
                let player = this.player.clone();
                this.player.update(cx, |it, cx| it.key(event, player, cx));
            }));
        let light = rgb(0xdddddd);
        if !speaker {
            let shown = (!is_black)
                .then(|| self.slide(page, f32::from(size.width), cx))
                .flatten();
            // Until it fills the screen, say how to get it there.
            let hint = (!window.is_fullscreen()).then(|| {
                let text = if places_windows(cx) {
                    tr!("Press F for full screen")
                } else {
                    tr!("Drag this window to the projector, then press F")
                };
                div()
                    .absolute()
                    .top_4()
                    .left_4()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x333333))
                    .text_color(light)
                    .child(text)
            });
            return base
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .children(shown)
                .children(hint);
        }
        // The speaker: this slide large, the next one small, notes below,
        // and a strip of slides to jump to.
        let width = f32::from(size.width);
        let current = self.slide(page, width * 0.55, cx);
        let next = (page + 1 < count)
            .then(|| self.slide(page + 1, width * 0.34, cx))
            .flatten();
        let notes: SharedString = if notes.trim().is_empty() {
            tr!("No notes for this slide.").into()
        } else {
            notes.into()
        };
        let mut thumbs = Vec::new();
        for shown in strip(page, count) {
            let image = self.slide(shown, STRIP_WIDTH, cx);
            let spent = self.player.read(cx).time_on(shown);
            let player = self.player.clone();
            thumbs.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        player.update(cx, |it, cx| it.go(shown, cx));
                    })
                    .child(
                        div()
                            .w(px(STRIP_WIDTH))
                            .h(px(STRIP_WIDTH * 9. / 16.))
                            .border_2()
                            .border_color(if shown == page {
                                rgb(0xf0b400)
                            } else {
                                rgb(0x000000)
                            })
                            .children(image),
                    )
                    .child(div().text_xs().child(if mode == Mode::Rehearsal {
                        format!("{} · {}", shown + 1, time(spent))
                    } else {
                        (shown + 1).to_string()
                    })),
            );
        }
        let keys = if mode == Mode::Rehearsal {
            tr!(
                "→ or Space: next · ←: back · number and Enter: go to slide · R: start again · Esc: stop"
            )
        } else {
            tr!(
                "→ or Space: next · ←: back · number and Enter: go to slide · B: black · S: swap views · D: slides to the next screen · F: full screen · R: clock from zero · Esc: stop"
            )
        };
        let this_slide = self.player.read(cx).time_on(page);
        base.flex()
            .flex_col()
            .p_4()
            .gap_3()
            .text_color(light)
            .child(
                div()
                    .flex()
                    .gap_4()
                    .h(px(f32::from(size.height) * 0.5))
                    .child(
                        div()
                            .w(px(width * 0.55))
                            .h_full()
                            .opacity(if is_black { 0.3 } else { 1. })
                            .children(current),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .child(div().text_sm().child(tr!("Next")))
                            .child(div().h(px(width * 0.34 * 9. / 16.)).children(next))
                            .child(div().text_3xl().child(time(elapsed)))
                            .child(
                                div()
                                    .text_sm()
                                    .child(tr!("This slide: {time}", time = time(this_slide))),
                            )
                            .child(div().text_sm().child(if typed.is_empty() {
                                tr!(
                                    "Slide {page} of {count}",
                                    page = (page + 1).to_string(),
                                    count = count.to_string()
                                )
                            } else {
                                tr!("Go to slide {page}", page = typed)
                            })),
                    ),
            )
            .child(div().flex_1().overflow_hidden().text_xl().child(notes))
            .child(div().flex().gap_2().justify_center().children(thumbs))
            .child(div().text_xs().child(keys))
    }
}

/// Opens one window of the player.
fn open(
    player: Entity<Player>,
    role: Role,
    placement: Placement,
    display: Option<Rc<dyn PlatformDisplay>>,
    cx: &mut App,
) {
    let window_size = gpui_kit::size(px(1280.), px(760.));
    let bounds = match (placement, &display) {
        (Placement::Window, _) => Bounds::centered(None, window_size, cx),
        (_, Some(display)) => display.bounds(),
        (_, None) => Bounds::centered(None, window_size, cx),
    };
    let title = match player.read(cx).mode {
        Mode::Talk => tr!("Ream: Slides"),
        Mode::Rehearsal => tr!("Ream: Rehearsal"),
    };
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(match placement {
            Placement::FullScreen => WindowBounds::Fullscreen(bounds),
            Placement::Maximized => WindowBounds::Maximized(bounds),
            Placement::Window => WindowBounds::Windowed(bounds),
        }),
        display_id: display.as_ref().map(|it| it.id()),
        app_id: Some("ream".into()),
        focus: true,
        ..Default::default()
    };
    let shared = player.clone();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| PlayerView {
            player: shared,
            role,
            focus: cx.focus_handle(),
        });
        window.focus(&view.read(cx).focus.clone(), cx);
        crate::settings::color_title_bar(window, cx);
        view
    });
    let placed = display.is_some() && role == Role::Slides && placement == Placement::FullScreen;
    cx.spawn(async move |cx| {
        let Ok((window, view)) = opened.await else {
            return;
        };
        player.update(cx, |it, _| {
            it.windows.push(window);
            if placed {
                it.slides_window = Some(window);
            }
        });
        // Each view follows the player.
        view.update(cx, |it, cx| {
            cx.observe(&it.player, |_, _, cx| cx.notify()).detach();
        });
    })
    .detach();
}

/// Starts the talk, or a rehearsal, from the first page of `pdf`. With two
/// screens, the audience gets the other one and the speaker this one.
pub fn present(pdf: Arc<Document>, notes: Vec<String>, mode: Mode, cx: &mut App) {
    let player = cx.new(|cx| Player::new(pdf, notes, mode, cx));
    let displays = cx.displays();
    let places = places_windows(cx);
    let primary = cx.primary_display();
    let other = displays
        .iter()
        .find(|it| Some(it.id()) != primary.as_ref().map(|it| it.id()))
        .cloned();
    for (role, placement) in layout(mode, displays.len(), places) {
        let display = match (role, places) {
            (_, false) => None,
            (Role::Slides, true) => other.clone().or(primary.clone()),
            (Role::Speaker, true) => primary.clone(),
        };
        open(player.clone(), role, placement, display, cx);
    }
}

/// Whether pages of `width` by `height` look like slides: wider than high.
pub fn looks_like_slides(width: f32, height: f32) -> bool {
    width > height
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    /// Three pages of slides, made by Typst.
    fn pdf() -> Arc<Document> {
        let folder = tempfile::tempdir().unwrap();
        let main = folder.path().join("main.typ");
        let mut compiler = ream_typeset::typst::Compiler::new(folder.path(), &main).unwrap();
        let text =
            "#set page(paper: \"presentation-16-9\")\nOne #pagebreak() Two #pagebreak() Three";
        let pdf = compiler.compile(&[(main, text.into())]).pdf.unwrap();
        Arc::new(Document::open(Arc::new(pdf)).unwrap())
    }

    fn view(window: AnyWindowHandle, cx: &mut TestAppContext) -> Entity<PlayerView> {
        window
            .update(cx, |root, _, cx| {
                let root = root.downcast::<gpui_kit::base::Root>().unwrap();
                root.read(cx)
                    .view()
                    .clone()
                    .downcast::<PlayerView>()
                    .unwrap()
            })
            .unwrap()
    }

    #[gpui_kit::test]
    fn keys_move_through_the_talk_and_escape_ends_it(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(crate::settings::Settings::default(), cx));
        let before = cx.windows().len();
        let notes = vec!["".into(), "Say two".into(), "".into()];
        cx.update(|cx| present(pdf(), notes, Mode::Talk, cx));
        cx.run_until_parked();
        let windows = cx.windows();
        assert_eq!(windows.len(), before + 1);
        let window = *windows.last().unwrap();
        let view = view(window, cx);
        let page = |cx: &mut TestAppContext| view.read_with(cx, |it, cx| it.player.read(cx).page);
        cx.simulate_keystrokes(window, "right space");
        cx.run_until_parked();
        assert_eq!(page(cx), 2);
        cx.simulate_keystrokes(window, "right left");
        cx.run_until_parked();
        assert_eq!(page(cx), 1);
        // A number and Enter go to that slide.
        cx.simulate_keystrokes(window, "3 enter");
        cx.run_until_parked();
        assert_eq!(page(cx), 2);
        cx.simulate_keystrokes(window, "1 enter");
        cx.run_until_parked();
        assert_eq!(page(cx), 0);
        // The speaker's view, with the notes and the strip, draws.
        assert!(!view.read_with(cx, |it, cx| it.shows_speaker(cx)));
        cx.simulate_keystrokes(window, "s");
        cx.run_until_parked();
        assert!(view.read_with(cx, |it, cx| it.shows_speaker(cx)));
        // F makes the window full screen, and back.
        cx.simulate_keystrokes(window, "f");
        cx.run_until_parked();
        let full = |cx: &mut TestAppContext| {
            window
                .update(cx, |_, window, _| window.is_fullscreen())
                .unwrap()
        };
        let was = full(cx);
        cx.simulate_keystrokes(window, "f");
        cx.run_until_parked();
        assert_ne!(full(cx), was);
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before);
    }

    #[gpui_kit::test]
    fn a_rehearsal_counts_the_time_of_each_slide(cx: &mut TestAppContext) {
        cx.update(|cx| crate::init(crate::settings::Settings::default(), cx));
        let before = cx.windows().len();
        cx.update(|cx| present(pdf(), Vec::new(), Mode::Rehearsal, cx));
        cx.run_until_parked();
        let window = *cx.windows().last().unwrap();
        assert_eq!(cx.windows().len(), before + 1);
        let view = view(window, cx);
        assert!(view.read_with(cx, |it, cx| it.shows_speaker(cx)));
        let player = view.read_with(cx, |it, _| it.player.clone());
        player.update(cx, |it, _| it.shown_since -= Duration::from_secs(70));
        cx.simulate_keystrokes(window, "right");
        cx.run_until_parked();
        player.read_with(cx, |it, _| {
            assert!(it.time_on(0) >= Duration::from_secs(70));
            assert!(it.time_on(1) < Duration::from_secs(70));
        });
        cx.simulate_keystrokes(window, "r");
        cx.run_until_parked();
        player.read_with(cx, |it, _| assert_eq!(it.time_on(0), Duration::ZERO));
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), before);
    }

    #[test]
    fn the_windows_suit_the_screens() {
        use Placement::*;
        use Role::*;
        assert_eq!(layout(Mode::Talk, 1, true), [(Slides, FullScreen)]);
        assert_eq!(layout(Mode::Talk, 1, false), [(Slides, FullScreen)]);
        assert_eq!(
            layout(Mode::Talk, 2, true),
            [(Slides, FullScreen), (Speaker, Maximized)]
        );
        // Wayland: the speaker drags the slides to the projector.
        assert_eq!(
            layout(Mode::Talk, 2, false),
            [(Slides, Window), (Speaker, Maximized)]
        );
        assert_eq!(layout(Mode::Rehearsal, 3, true), [(Speaker, Window)]);
    }

    #[test]
    fn the_strip_stays_around_the_slide() {
        assert_eq!(strip(0, 3), 0..3);
        assert_eq!(strip(0, 20), 0..9);
        assert_eq!(strip(10, 20), 6..15);
        assert_eq!(strip(19, 20), 11..20);
        assert_eq!(strip(0, 0), 0..0);
    }

    #[test]
    fn slides_are_wider_than_high() {
        assert!(looks_like_slides(842., 474.));
        assert!(!looks_like_slides(595., 842.));
        assert!(!looks_like_slides(500., 500.));
    }

    #[test]
    fn the_clock_reads_minutes_and_seconds() {
        assert_eq!(time(Duration::from_secs(65)), "1:05");
        assert_eq!(time(Duration::from_secs(3600)), "60:00");
    }
}
