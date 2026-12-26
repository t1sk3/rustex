use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{
    App, Global, SharedString, Window, WindowAppearance,
    component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry},
    px,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follow the desktop.
    #[default]
    System,
    Light,
    Dark,
}

/// What "New document" starts with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewDocuments {
    #[default]
    Typst,
    Latex,
}

impl NewDocuments {
    pub fn other(self) -> Self {
        match self {
            Self::Typst => Self::Latex,
            Self::Latex => Self::Typst,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Of the interface, such as `nl`. Empty for that of the system.
    pub language: String,
    pub appearance: Appearance,
    /// Names of themes. Empty for the usual ones.
    pub light_theme: String,
    pub dark_theme: String,
    /// In pixels. `None` for the usual sizes.
    pub text_size: Option<f32>,
    pub interface_size: Option<f32>,
    /// For the source text. Empty for the usual one.
    pub font: String,
    /// The keys of commands, by the names of their actions. Empty for none.
    pub shortcuts: BTreeMap<String, String>,
    /// Do not ask GitHub whether a newer Ream is out.
    pub no_updates: bool,
    /// A newer version that the user does not want to hear about.
    pub skipped_version: String,
    /// Darken preview pages in dark mode.
    pub dim_pages: bool,
    /// Edit text with the keys of Vim.
    pub vim: bool,
    /// Save shortly after each change.
    pub autosave: bool,
    pub new_documents: NewDocuments,
    /// Let LaTeX run programs in the user's own projects: shell escape and
    /// the project's latexmkrc.
    pub own_shell_escape: bool,
    pub own_latexmkrc: bool,
    /// Do not let LuaLaTeX or Tectonic build the user's own projects, which
    /// they do unless the user says so.
    pub no_own_lualatex: bool,
    /// The same for shared projects, which others can change. Off again
    /// when a session starts, except in `trusted_shared` projects.
    pub shared_shell_escape: bool,
    pub shared_latexmkrc: bool,
    pub shared_lualatex: bool,
    pub trusted_shared: BTreeSet<PathBuf>,
    /// What is kept for each of the `trusted_shared` projects: shell escape,
    /// latexmkrc, and LuaLaTeX with Tectonic. Another shared project never
    /// gets them.
    pub kept_trust: BTreeMap<PathBuf, [bool; 3]>,
    /// Project folders that others could change: shared by the user or
    /// joined, in a session, on a server or through a folder. They stay
    /// shared projects after that, also without a connection.
    pub from_others: BTreeSet<PathBuf>,
    pub hide_outline: bool,
    pub no_spelling: bool,
    pub no_grammar: bool,
    /// The language of documents that do not say theirs, such as `en-gb`.
    pub spelling: String,
    /// Words that the user knows to be right, in small letters.
    pub words: BTreeSet<String>,
    /// A LanguageTool server that checks the grammar in all languages, such
    /// as `http://localhost:8081`. Empty for none.
    pub languagetool: String,
    /// Text without grammar mistakes, whatever we think.
    pub accepted: BTreeSet<String>,
    /// Do not offer language servers any more.
    pub no_server_offer: bool,
    /// Folders that were open before, the last one first.
    pub recent_folders: Vec<PathBuf>,
    /// The chosen main file of each project folder.
    pub main_files: BTreeMap<PathBuf, PathBuf>,
    /// Project folders in which agents may edit without asking.
    pub accept_edits: BTreeSet<PathBuf>,
    /// What others in a shared project see.
    pub name: String,
    /// The relay for projects that the user shares, instead of public ones.
    pub relay: String,
    /// People the user worked with before.
    pub friends: Vec<ream_collab::Friend>,
    /// The code of the user's own server.
    pub server: String,
    /// Projects on a server, the user's own or someone else's.
    pub server_projects: Vec<ServerProject>,
    /// Projects shared through a folder.
    pub sealed: Vec<crate::workspace::SealedProject>,
    /// More AI agents than the ones we know.
    pub agents: Vec<ream_agents::Command>,
    /// `None` keeps the settings in memory.
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// How to get back to a project on a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProject {
    pub invite: String,
    /// The copy on this computer.
    pub folder: PathBuf,
}

impl Global for Settings {}

impl Settings {
    /// Running programs in a shared project is off again for each session,
    /// unless the user keeps it for this project.
    pub fn begin_session(&mut self, folder: Option<&Path>) {
        let kept = folder
            .filter(|it| self.trusted_shared.contains(*it))
            .and_then(|it| self.kept_trust.get(it).copied())
            .unwrap_or_default();
        [
            self.shared_shell_escape,
            self.shared_latexmkrc,
            self.shared_lualatex,
        ] = kept;
    }

    /// Keeps what is allowed now for `folder`, if the user keeps it.
    pub fn remember_kept(&mut self, folder: &Path) {
        if self.trusted_shared.contains(folder) {
            let now = [
                self.shared_shell_escape,
                self.shared_latexmkrc,
                self.shared_lualatex,
            ];
            self.kept_trust.insert(folder.to_path_buf(), now);
        } else {
            self.kept_trust.remove(folder);
        }
    }

    /// The file in the user's configuration folder.
    pub fn default_path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("ream").join("settings.json"))
    }

    pub fn load(path: Option<PathBuf>) -> Self {
        let mut settings = path.as_deref().map_or_else(Self::default, Self::read);
        settings.path = path;
        settings
    }

    fn read(path: &Path) -> Self {
        let text = match fs::read(path) {
            Ok(text) => text,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    eprintln!("ream: cannot read {}: {error}", path.display());
                }
                return Self::default();
            }
        };
        serde_json::from_slice(&text).unwrap_or_else(|error| {
            // Keep the damaged file; the next change writes a new one.
            let backup = path.with_extension("json.bad");
            eprintln!("ream: {} is damaged: {error}", path.display());
            fs::rename(path, backup).ok();
            Self::default()
        })
    }

    fn write(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(path, serde_json::to_vec_pretty(self)?)?;
        // Codes and invites are not for other users of the computer.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// Changes the settings and saves them.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let settings = cx.global_mut::<Self>();
        change(settings);
        if let Err(error) = settings.write() {
            eprintln!("ream: cannot save the settings: {error}");
        }
    }
}

/// Colours the interface and the source text as the settings say.
pub fn apply_appearance(window: &mut Window, cx: &mut App) {
    let Settings {
        light_theme,
        dark_theme,
        text_size,
        interface_size,
        font,
        ..
    } = cx.global::<Settings>().clone();
    let registry = ThemeRegistry::global(cx);
    let find = |name: &str, usual: &Rc<ThemeConfig>| {
        let known = registry.themes().get(name);
        let known = known.filter(|it| it.mode == usual.mode);
        known.unwrap_or(usual).clone()
    };
    let light = find(&light_theme, registry.default_light_theme());
    let dark = find(&dark_theme, registry.default_dark_theme());
    // Loaded by the change below.
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    let appearance = cx.global::<Settings>().appearance;
    force_appearance(appearance, cx);
    match appearance {
        Appearance::System => Theme::sync_system_appearance(Some(window), cx),
        Appearance::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    // Without its font, text cannot be drawn at all.
    let font = if !font.is_empty() && cx.text_system().all_font_names().contains(&font) {
        font.into()
    } else {
        cx.global::<UsualFont>().0.clone()
    };
    Theme::update(cx, |theme| {
        let size = |size: Option<f32>, usual: f32, range: RangeInclusive<f32>| {
            px(size.unwrap_or(usual).clamp(*range.start(), *range.end()))
        };
        theme.mono_font_size = size(text_size, TEXT_SIZE, TEXT_SIZES);
        theme.font_size = size(interface_size, INTERFACE_SIZE, INTERFACE_SIZES);
        theme.mono_font_family = font;
    });
    window.refresh();
    color_title_bar(window, cx);
    // The other windows follow. This one does so again: when the system
    // changes, gpui colours the bar as the system is, but only after this.
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            for window in cx.windows() {
                window
                    .update(cx, |_, window, cx| color_title_bar(window, cx))
                    .ok();
            }
        });
    })
    .detach();
}

/// What the windows were told to look like, whatever the system says.
#[derive(Default)]
struct ForcedAppearance(Option<WindowAppearance>);

impl Global for ForcedAppearance {}

/// macOS draws the title bars, and has to know that Ream looks otherwise
/// than the system. Elsewhere this does nothing.
fn force_appearance(appearance: Appearance, cx: &mut App) {
    let forced = match appearance {
        Appearance::System => None,
        Appearance::Light => Some(WindowAppearance::Light),
        Appearance::Dark => Some(WindowAppearance::Dark),
    };
    // Each change calls `apply_appearance` again.
    if cx.default_global::<ForcedAppearance>().0 != forced {
        cx.set_global(ForcedAppearance(forced));
        cx.set_window_appearance(forced);
    }
}

/// Windows draws the title bar, and gpui only tells it whether the system is
/// dark, not whether Ream is.
#[cfg(windows)]
pub fn color_title_bar(window: &Window, cx: &App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let is_dark = i32::from(cx.theme().is_dark());
    // The window is there for as long as `window` is borrowed, and Windows
    // reads four bytes, the size of `is_dark`. Windows 10 before 2004 does
    // not know this and refuses, which leaves the bar as it was.
    #[allow(unsafe_code)]
    unsafe {
        DwmSetWindowAttribute(
            handle.hwnd.get() as _,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const is_dark).cast(),
            size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn color_title_bar(_: &Window, _: &App) {}

pub const TEXT_SIZE: f32 = 13.;
pub const TEXT_SIZES: RangeInclusive<f32> = 8.0..=40.;
pub const INTERFACE_SIZE: f32 = 16.;
pub const INTERFACE_SIZES: RangeInclusive<f32> = 12.0..=28.;

/// For source text, as the system has it.
struct UsualFont(SharedString);

impl Global for UsualFont {}

/// Before the first window.
/// The components' own texts, such as "Search…", follow Ream's language
/// where they have it, and are English otherwise.
pub fn follow_language() {
    let code = ream_i18n::language().unwrap_or("en").replace('_', "-");
    gpui_kit::component::set_locale(&code);
    crate::component_texts::lend();
}

/// The language that the texts are in, as the settings name it.
struct ShownLanguage(String);

impl Global for ShownLanguage {}

pub fn init(settings: Settings, cx: &mut App) {
    cx.set_global(ShownLanguage(settings.language.clone()));
    cx.set_global(settings);
    // A new language shows at once, in every window and menu.
    cx.observe_global::<Settings>(|cx| {
        let wanted = cx.global::<Settings>().language.clone();
        if cx.global::<ShownLanguage>().0 != wanted {
            ream_i18n::set_language(Some(wanted.as_str()).filter(|it| !it.is_empty()));
            follow_language();
            cx.set_global(ShownLanguage(wanted));
            cx.refresh_windows();
        }
    })
    .detach();
    cx.set_global(UsualFont(cx.theme().mono_font_family.clone()));
    crate::themes::load(cx);
}

pub fn set_appearance(appearance: Appearance, window: &mut Window, cx: &mut App) {
    Settings::update(cx, |settings| settings.appearance = appearance);
    apply_appearance(window, cx);
}

pub fn toggle_appearance(window: &mut Window, cx: &mut App) {
    let next = if cx.theme().is_dark() {
        Appearance::Light
    } else {
        Appearance::Dark
    };
    set_appearance(next, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart_and_damage() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new").join("settings.json");
        let mut settings = Settings::load(Some(path.clone()));
        assert_eq!(settings.appearance, Appearance::System);
        settings.appearance = Appearance::Dark;
        settings.write().unwrap();
        assert_eq!(Settings::load(Some(path.clone())), settings);

        fs::write(&path, "{ nonsense").unwrap();
        assert_eq!(
            Settings::load(Some(path.clone())).appearance,
            Appearance::System
        );
        assert!(path.with_extension("json.bad").exists());
    }

    #[test]
    fn programs_in_shared_projects_are_allowed_per_session() {
        let mut settings = Settings {
            own_shell_escape: true,
            shared_shell_escape: true,
            shared_latexmkrc: true,
            shared_lualatex: true,
            ..Settings::default()
        };
        let kept = Path::new("/kept");
        settings.trusted_shared.insert(kept.to_path_buf());
        settings.remember_kept(kept);
        settings.begin_session(Some(kept));
        assert!(settings.shared_shell_escape && settings.shared_latexmkrc);
        assert!(settings.shared_lualatex);
        settings.begin_session(Some(Path::new("/other")));
        assert!(!settings.shared_shell_escape && !settings.shared_latexmkrc);
        assert!(!settings.shared_lualatex);
        // What was allowed for another project does not reach a kept one.
        settings.shared_shell_escape = true;
        settings.shared_lualatex = false;
        settings.begin_session(Some(kept));
        assert!(settings.shared_lualatex && settings.shared_latexmkrc);
        // Kept, but with nothing remembered yet, as in older settings.
        settings.trusted_shared.insert(PathBuf::from("/old"));
        settings.begin_session(Some(Path::new("/old")));
        assert!(!settings.shared_shell_escape && !settings.shared_lualatex);
        // The user's own projects keep what they allowed.
        assert!(settings.own_shell_escape && !settings.no_own_lualatex);
    }
}
