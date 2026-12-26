//! The files of a shared project, on disk and as documents that merge.
//!
//! Every file has an id that stays the same when it is renamed. The host
//! decides what a file is called: guests change names right away, but take over
//! what the host answers. Everyone hears from the host in the same order, so all
//! end up with the same names.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context as _, Result, ensure};
use loro::VersionVector;
use ream_project::{Entry, TextFile, manage, scan};
use sha2::{Digest as _, Sha256};

use crate::{
    FileId, Message, ProjectId, SharedText,
    memory::{self, Memory, Saved, SavedContent, SavedFile},
};

/// Larger files are left out. They are more likely results than sources.
const MAX_FILE: u64 = 40_000_000;

pub(crate) type Hash = [u8; 32];

struct File {
    /// Relative to the project, with `/` between its parts.
    path: String,
    content: Content,
    /// A snapshot and its version, to make it only once.
    snapshot: Option<(VersionVector, Vec<u8>)>,
}

enum Content {
    Text {
        text: SharedText,
        /// The text is newer than the one on disk.
        unwritten: bool,
    },
    Binary {
        hash: Hash,
        /// When the file had this content, to notice changes without reading.
        stamp: Option<Stamp>,
    },
}

type Stamp = (SystemTime, u64);

/// What a message did to our copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new file, or new content of an image.
    Files,
    /// The text of a file changed. Its editor needs the update as well.
    Text {
        id: FileId,
        update: Vec<u8>,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    Removed(PathBuf),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Taken {
    pub changes: Vec<Change>,
    /// For everyone but the sender. Only the host has any.
    pub relay: Vec<Message>,
    /// For the sender.
    pub reply: Vec<Message>,
}

/// What happened to a guest's copy since the last session. It is settled while
/// the host sends its version.
#[derive(Default)]
struct Offline {
    /// The last state that this copy and the host had in common.
    base: BTreeMap<FileId, Base>,
    seen: BTreeSet<FileId>,
    /// The same for folders.
    folders: BTreeSet<String>,
    seen_folders: BTreeSet<String>,
    renamed: Vec<FileId>,
    news: Vec<Message>,
}

/// Names of files, and whether folders are there, as a guest told the host,
/// oldest first. The host confirms each. When it confirms an older one, the
/// guest has gone on already, and must not go back to it.
#[derive(Default)]
struct Unconfirmed {
    names: BTreeMap<FileId, Vec<String>>,
    folders: BTreeMap<String, Vec<bool>>,
}

impl Unconfirmed {
    fn told(&mut self, messages: &[Message]) {
        for message in messages {
            match message {
                Message::Text { id, path, .. }
                | Message::Binary {
                    id,
                    path,
                    base: None,
                    ..
                }
                | Message::Moved { id, path } => {
                    self.names.entry(*id).or_default().push(path.clone());
                }
                Message::Folder { path, is_there } => {
                    self.folders
                        .entry(path.clone())
                        .or_default()
                        .push(*is_there);
                }
                Message::Removed { id } => {
                    self.names.remove(id);
                }
                _ => {}
            }
        }
    }

    /// Whether a message from the host confirms something that this guest has
    /// changed again since.
    fn is_outdated(&mut self, message: &Message) -> bool {
        match message {
            Message::Moved { id, path } => confirm(&mut self.names, id, path),
            Message::Folder { path, is_there } => confirm(&mut self.folders, path, is_there),
            _ => false,
        }
    }
}

/// Forgets what was told up to `value`, and returns whether something else
/// was told last. A `value` that was never told comes from someone else, or
/// is another name that the host chose instead. Which one cannot be known, so
/// from then on the guest follows all that the host says.
fn confirm<K: Ord, V: PartialEq>(told: &mut BTreeMap<K, Vec<V>>, key: &K, value: &V) -> bool {
    let Some(values) = told.get_mut(key) else {
        return false;
    };
    let is_last = values.last() == Some(value);
    let Some(at) = values.iter().position(|it| it == value) else {
        told.remove(key);
        return false;
    };
    values.drain(..=at);
    if values.is_empty() {
        told.remove(key);
    }
    !is_last
}

#[derive(Clone)]
struct Base {
    path: String,
    content: BaseContent,
}

#[derive(Clone)]
enum BaseContent {
    Text(VersionVector),
    Binary(Hash),
}

/// A project that several people have a copy of.
///
/// It holds every text file. One that is open in an editor is a copy of its
/// own there; the two exchange updates like two computers do.
pub struct SharedProject {
    id: ProjectId,
    root: PathBuf,
    memory: Option<Memory>,
    /// Present until the host has sent everything.
    offline: Option<Offline>,
    is_old: bool,
    is_host: bool,
    /// What changes here stays here.
    is_viewer: bool,
    files: BTreeMap<FileId, File>,
    /// Folders that are shared of their own, as they were empty.
    folders: BTreeSet<String>,
    /// Deleted by others, but still on disk because that failed.
    leftovers: BTreeSet<PathBuf>,
    /// What this guest told the host, until the host confirms it.
    unconfirmed: Unconfirmed,
    /// Gets rid of a file that someone else deleted.
    pub discard: fn(&Path) -> io::Result<()>,
}

impl SharedProject {
    /// Shares what is in a folder. Files that are `open` come with their
    /// [`SharedText::snapshot`], which may have unsaved text.
    ///
    /// With a `store`, it is the same project as the last time, and those who
    /// have a copy can go on with theirs.
    pub fn share(root: &Path, open: &[(PathBuf, Vec<u8>)], store: Option<&Path>) -> Result<Self> {
        let mut this = Self::empty(root.to_path_buf());
        this.is_host = true;
        getrandom::fill(&mut this.id).context("no random numbers")?;
        if let Some(store) = store {
            let memory = Memory::open(store, root)?;
            let memory = memory.context("this folder is in a session already")?;
            if let Some(saved) = memory.load().filter(|it| it.root == root) {
                this.id = saved.project;
                this.restore(saved, open)?;
            }
            this.memory = Some(memory);
        }
        let known: BTreeSet<_> = this.files.values().map(|it| it.path.clone()).collect();
        for (path, file) in this.files_on_disk() {
            if known.contains(&path) {
                continue;
            }
            let snapshot = open.iter().find(|(open, _)| *open == file);
            let content = match snapshot {
                Some((_, snapshot)) => Content::Text {
                    text: SharedText::from_snapshot(snapshot)?,
                    unwritten: false,
                },
                None => match read(&file)? {
                    Some((content, _)) => content,
                    None => continue,
                },
            };
            this.insert(new_id()?, path, content);
        }
        for (path, _) in this.folders_on_disk() {
            this.folders.insert(path);
        }
        this.save(false)?;
        Ok(this)
    }

    /// Hosts a copy that only sessions change, such as on a server. What was
    /// saved counts, and not what is on disk: a crash may have come between the
    /// two.
    pub fn keep(root: &Path, store: &Path) -> Result<Self> {
        let mut this = Self::empty(root.to_path_buf());
        this.is_host = true;
        let memory = Memory::open_only(store, root)?;
        let memory = memory.context("this project is in use already")?;
        let saved = memory.load().context("the project cannot be read")?;
        this.id = saved.project;
        for SavedFile { id, path, content } in saved.files {
            let place = root.join(&path);
            let content = match content {
                SavedContent::Folder => {
                    if this.check_folders(&path).is_ok() && fs::create_dir_all(&place).is_ok() {
                        this.folders.insert(path);
                    }
                    continue;
                }
                SavedContent::Text(snapshot) => {
                    let text = SharedText::from_snapshot(&snapshot)?;
                    let disk = TextFile::open(&place).ok().map(|it| it.1);
                    let unwritten = disk.is_none_or(|it| it != text.text());
                    Content::Text { text, unwritten }
                }
                SavedContent::Binary(_) => {
                    let stamp = stamp_of(&place);
                    let Ok(bytes) = fs::read(&place) else {
                        continue;
                    };
                    let hash = hash_of(&bytes);
                    Content::Binary { hash, stamp }
                }
            };
            this.insert(id, path, content);
        }
        this.memory = Some(memory);
        this.write_files(&BTreeSet::new())?;
        Ok(this)
    }

    /// A guest's copy: the one from last time if there is one, or else a new
    /// one in `new_folder`.
    pub fn join(
        id: ProjectId,
        store: Option<&Path>,
        new_folder: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<Self> {
        if let Some((memory, saved)) = store.and_then(|it| memory::find(it, id)) {
            let mut this = Self::empty(saved.root.clone());
            this.id = id;
            let (base, folders) = this.restore(saved, &[])?;
            this.memory = Some(memory);
            this.is_old = true;
            this.offline = Some(Offline {
                base,
                folders,
                ..Offline::default()
            });
            return Ok(this);
        }
        let mut this = Self::empty(new_folder()?);
        this.id = id;
        if let Some(store) = store {
            this.memory = Memory::open(store, &this.root)?;
        }
        this.offline = Some(Offline::default());
        Ok(this)
    }

    /// Like [`Self::join`], for someone who may not change anything. Files that
    /// they changed meanwhile stay under a new name.
    pub fn join_to_view(
        id: ProjectId,
        store: Option<&Path>,
        new_folder: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<Self> {
        let Some((memory, saved)) = store.and_then(|it| memory::find(it, id)) else {
            let mut this = Self::join(id, store, new_folder)?;
            this.is_viewer = true;
            return Ok(this);
        };
        let mut this = Self::empty(saved.root.clone());
        this.id = id;
        (this.is_old, this.is_viewer) = (true, true);
        let mut offline = Offline::default();
        for SavedFile { id, path, content } in saved.files {
            if this.check_folders(&path).is_err() {
                continue;
            }
            let place = this.root.join(&path);
            if let SavedContent::Folder = content {
                fs::create_dir_all(&place)?;
                offline.folders.insert(path.clone());
                this.folders.insert(path);
                continue;
            }
            let aside = || {
                if fs::symlink_metadata(&place).is_ok() {
                    fs::rename(&place, free_place(&place, |_| true))?;
                }
                io::Result::Ok(())
            };
            let (content, was) = match content {
                SavedContent::Text(snapshot) => {
                    let text = SharedText::from_snapshot(&snapshot)?;
                    let disk = TextFile::open(&place).ok().map(|it| it.1);
                    let unwritten = disk.is_none_or(|it| it != text.text());
                    if unwritten {
                        aside()?;
                    }
                    let was = BaseContent::Text(text.version());
                    (Content::Text { text, unwritten }, was)
                }
                SavedContent::Binary(hash) => {
                    let stamp = stamp_of(&place);
                    if !fs::read(&place).is_ok_and(|it| hash_of(&it) == hash) {
                        // It arrives again.
                        aside()?;
                        continue;
                    }
                    (Content::Binary { hash, stamp }, BaseContent::Binary(hash))
                }
                SavedContent::Folder => continue,
            };
            let base = Base {
                path: path.clone(),
                content: was,
            };
            offline.base.insert(id, base);
            this.insert(id, path, content);
        }
        this.memory = Some(memory);
        this.offline = Some(offline);
        Ok(this)
    }

    pub fn id(&self) -> ProjectId {
        self.id
    }

    /// Goes on as the host's copy, when the host hands the session over.
    pub fn become_host(&mut self) {
        self.is_host = true;
        self.is_viewer = false;
        self.offline = None;
        self.unconfirmed = Unconfirmed::default();
    }

    /// Whether this copy is from an earlier session.
    pub fn is_old(&self) -> bool {
        self.is_old
    }

    /// Goes on with the files from last time, and finds out what happened to
    /// them. Returns what they were like.
    fn restore(
        &mut self,
        saved: Saved,
        open: &[(PathBuf, Vec<u8>)],
    ) -> Result<(BTreeMap<FileId, Base>, BTreeSet<String>)> {
        let mut base = BTreeMap::new();
        let mut folders = BTreeSet::new();
        let mut disk: BTreeMap<String, PathBuf> = self.files_on_disk().into_iter().collect();
        let mut missing = Vec::new();
        for SavedFile { id, path, content } in saved.files {
            if let SavedContent::Folder = content {
                // Deleted meanwhile if it is gone.
                if self.check_folders(&path).is_ok() && self.root.join(&path).is_dir() {
                    self.folders.insert(path.clone());
                }
                folders.insert(path);
                continue;
            }
            let Some(place) = disk.remove(&path) else {
                missing.push((id, path, content));
                continue;
            };
            let (content, was) = match content {
                SavedContent::Text(snapshot) => {
                    let mut text = SharedText::from_snapshot(&snapshot)?;
                    let was = text.version();
                    let now = match open.iter().find(|(open, _)| *open == place) {
                        Some((_, snapshot)) => SharedText::from_snapshot(snapshot)?.text(),
                        None => match TextFile::open(&place) {
                            Ok((_, now)) => now,
                            Err(_) => continue,
                        },
                    };
                    if text.text() != now && !saved.clean {
                        // It counts as another file, so that both stay.
                        continue;
                    }
                    text.replace(&now)?;
                    let unwritten = false;
                    (Content::Text { text, unwritten }, BaseContent::Text(was))
                }
                SavedContent::Binary(was) => {
                    let stamp = stamp_of(&place);
                    let Ok(now) = fs::read(&place) else { continue };
                    let hash = hash_of(&now);
                    (Content::Binary { hash, stamp }, BaseContent::Binary(was))
                }
                SavedContent::Folder => continue,
            };
            let was = Base {
                path: path.clone(),
                content: was,
            };
            base.insert(id, was);
            self.insert(id, path, content);
        }
        // A new file with the very same content is a renamed one.
        let mut new = Vec::new();
        if !missing.is_empty() {
            for (path, place) in disk {
                if let Some((content, _)) = read(&place)? {
                    new.push((path, content));
                }
            }
        }
        for (id, path, content) in missing {
            let (content, was) = match content {
                SavedContent::Text(snapshot) => {
                    let text = SharedText::from_snapshot(&snapshot)?;
                    let was = BaseContent::Text(text.version());
                    let unwritten = false;
                    (Content::Text { text, unwritten }, was)
                }
                SavedContent::Binary(hash) => {
                    let stamp = None;
                    (Content::Binary { hash, stamp }, BaseContent::Binary(hash))
                }
                SavedContent::Folder => continue,
            };
            if let Some(index) = new.iter().position(|(_, it)| is_same(it, &content)) {
                // With the history that the others know.
                self.insert(id, new.remove(index).0, content);
            }
            base.insert(id, Base { path, content: was });
        }
        Ok((base, folders))
    }

    /// Remembers this copy for the next session. `clean` if this one is over
    /// and all files are written.
    pub fn save(&mut self, clean: bool) -> Result<()> {
        // Half a project would look as if the rest had been deleted.
        if self.offline.is_some() {
            return Ok(());
        }
        let Some(memory) = &self.memory else {
            return Ok(());
        };
        let mut files = Vec::new();
        for (id, file) in &mut self.files {
            let content = match &file.content {
                Content::Text { text, .. } => {
                    let version = text.version();
                    let snapshot = match &file.snapshot {
                        Some((of, snapshot)) if *of == version => snapshot.clone(),
                        _ => text.snapshot()?,
                    };
                    file.snapshot = Some((version, snapshot.clone()));
                    SavedContent::Text(snapshot)
                }
                Content::Binary { hash, .. } => SavedContent::Binary(*hash),
            };
            files.push(SavedFile {
                id: *id,
                path: file.path.clone(),
                content,
            });
        }
        for path in &self.folders {
            files.push(SavedFile {
                id: 0,
                path: path.clone(),
                content: SavedContent::Folder,
            });
        }
        memory.save(&Saved {
            project: self.id,
            root: self.root.clone(),
            clean,
            files,
        })
    }

    /// To be filled by [`Self::take`].
    fn empty(root: PathBuf) -> Self {
        Self {
            id: ProjectId::default(),
            root,
            memory: None,
            offline: None,
            is_old: false,
            is_host: false,
            is_viewer: false,
            files: BTreeMap::new(),
            folders: BTreeSet::new(),
            leftovers: BTreeSet::new(),
            unconfirmed: Unconfirmed::default(),
            discard: manage::move_to_trash,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn files_on_disk(&self) -> Vec<(String, PathBuf)> {
        let mut files = Vec::new();
        let mut entries = scan(&self.root);
        while let Some(Entry { path, children, .. }) = entries.pop() {
            match children {
                Some(children) => entries.extend(children),
                None => {
                    // A link could lead out of the project.
                    let is_plain = fs::symlink_metadata(&path)
                        .is_ok_and(|it| it.is_file() && it.len() <= MAX_FILE);
                    if let Some(name) = self.name_of(&path).filter(|_| is_plain) {
                        files.push((name, path));
                    }
                }
            }
        }
        files.sort();
        files
    }

    /// Folders with nothing in them. One with files that are not shared, such
    /// as hidden ones, does not count: when someone deletes or renames a
    /// folder, those stay behind here, and it must not come back for everyone.
    fn folders_on_disk(&self) -> Vec<(String, PathBuf)> {
        let mut folders = Vec::new();
        let mut entries = scan(&self.root);
        while let Some(Entry { path, children, .. }) = entries.pop() {
            let Some(children) = children else {
                continue;
            };
            let is_plain = fs::symlink_metadata(&path).is_ok_and(|it| it.is_dir());
            if children.is_empty()
                && is_plain
                && only_clutter(&path).is_some()
                && let Some(name) = self.name_of(&path)
            {
                folders.push((name, path));
            }
            entries.extend(children);
        }
        folders.sort();
        folders
    }

    /// What the others call a file of ours.
    pub fn name_of(&self, file: &Path) -> Option<String> {
        let parts: Option<Vec<_>> = file
            .strip_prefix(&self.root)
            .ok()?
            .components()
            .map(|part| part.as_os_str().to_str())
            .collect();
        Some(parts?.join("/")).filter(|it| is_safe_path(it))
    }

    pub fn id_of(&self, file: &Path) -> Option<FileId> {
        let name = self.name_of(file)?;
        let mut files = self.files.iter();
        files.find(|(_, it)| it.path == name).map(|(id, _)| *id)
    }

    /// Where a shared file is on this computer.
    pub fn location(&self, id: FileId) -> Option<PathBuf> {
        Some(self.root.join(&self.files.get(&id)?.path))
    }

    pub fn text(&self, id: FileId) -> Option<&SharedText> {
        match &self.files.get(&id)?.content {
            Content::Text { text, .. } => Some(text),
            Content::Binary { .. } => None,
        }
    }

    /// All text files, for someone who joins.
    pub fn text_messages(&self) -> Result<Vec<Message>> {
        let mut messages = Vec::new();
        for (id, file) in &self.files {
            if let Content::Text { text, .. } = &file.content {
                messages.push(Message::Text {
                    id: *id,
                    path: file.path.clone(),
                    snapshot: text.snapshot()?,
                });
            }
        }
        for path in &self.folders {
            let path = path.clone();
            messages.push(Message::Folder {
                path,
                is_there: true,
            });
        }
        Ok(messages)
    }

    /// The other files, to be read without holding up the interface.
    pub fn binaries(&self) -> Vec<FileId> {
        let files = self.files.iter();
        files
            .filter(|(_, it)| matches!(it.content, Content::Binary { .. }))
            .map(|(id, _)| *id)
            .collect()
    }

    /// For someone who joins, with the name that the file has by now. `None` if
    /// this is not the content that the others have.
    pub fn binary_message(&self, id: FileId, content: Vec<u8>) -> Option<Message> {
        let file = self.files.get(&id)?;
        match file.content {
            Content::Binary { hash, .. } if hash == hash_of(&content) => {}
            _ => return None,
        }
        let path = file.path.clone();
        Some(Message::Binary {
            id,
            path,
            base: None,
            content,
        })
    }

    /// Applies what someone else did. Other messages than those about files
    /// do nothing.
    pub fn take(&mut self, message: Message) -> Result<Taken> {
        if let Message::Folder {
            path,
            is_there: true,
        } = &message
            && let Some(offline) = &mut self.offline
        {
            offline.seen_folders.insert(path.clone());
            if offline.folders.contains(path) && !self.folders.contains(path) {
                // We deleted it.
                offline.news.push(Message::Folder {
                    path: path.clone(),
                    is_there: false,
                });
                return Ok(Taken::default());
            }
        }
        if let Message::Text { id, .. } | Message::Binary { id, base: None, .. } = &message
            && let Some(mut offline) = self.offline.take()
        {
            let base = offline.base.get(id).filter(|_| offline.seen.insert(*id));
            let taken = match base.cloned() {
                Some(base) => self.take_again(message, &base, &mut offline),
                None => self.take_new(message),
            };
            self.offline = Some(offline);
            return taken;
        }
        self.take_new(message)
    }

    /// Takes the host's version of a file that we had in an earlier session.
    fn take_again(
        &mut self,
        message: Message,
        base: &Base,
        offline: &mut Offline,
    ) -> Result<Taken> {
        let (id, path, mut taken) = match message {
            Message::Text { id, path, snapshot } => {
                let theirs = SharedText::from_snapshot(&snapshot)?.version();
                let BaseContent::Text(was) = &base.content else {
                    return Ok(Taken::default());
                };
                if !self.files.contains_key(&id) {
                    if was.includes_vv(&theirs) {
                        offline.news.push(Message::Removed { id });
                        return Ok(Taken::default());
                    }
                    // Others went on with what we deleted.
                    return self.take_text(id, path, snapshot);
                }
                let taken = self.take_update(id, snapshot)?;
                if let Some(text) = self.text(id)
                    && let Some(update) = text.news_for(&theirs)?
                {
                    offline.news.push(Message::Update { id, update });
                }
                (id, path, taken)
            }
            Message::Binary {
                id, path, content, ..
            } => {
                let BaseContent::Binary(was) = base.content else {
                    return Ok(Taken::default());
                };
                let theirs = hash_of(&content);
                let place = self.location(id);
                let Some(Content::Binary { hash, .. }) =
                    self.files.get_mut(&id).map(|it| &mut it.content)
                else {
                    if theirs == was {
                        offline.news.push(Message::Removed { id });
                        return Ok(Taken::default());
                    }
                    return self.take_binary(id, path, None, content);
                };
                let ours = *hash;
                let taken = if ours == theirs {
                    Taken::default()
                } else if theirs == was {
                    offline.news.push(Message::Binary {
                        id,
                        path: path.clone(),
                        base: Some(theirs),
                        content: fs::read(place.context("no such file")?)?,
                    });
                    Taken::default()
                } else {
                    // If both changed it, this keeps ours as a new file.
                    *hash = was;
                    self.take_binary(id, path.clone(), None, content)?
                };
                (id, path, taken)
            }
            _ => return Ok(Taken::default()),
        };
        if path != base.path {
            taken.changes.extend(self.take_move(id, &path)?.changes);
        } else if self.files.get(&id).is_some_and(|it| it.path != path) {
            offline.renamed.push(id);
        }
        Ok(taken)
    }

    /// To be called when the host has sent everything. Returns what it does not
    /// know yet.
    pub fn arrived(&mut self) -> Result<Vec<Message>> {
        let mut news = Vec::new();
        if let Some(offline) = self.offline.take() {
            for (id, base) in &offline.base {
                let Some(file) = self.files.get(id).filter(|_| !offline.seen.contains(id)) else {
                    continue;
                };
                let is_changed = match (&file.content, &base.content) {
                    (Content::Text { text, .. }, BaseContent::Text(was)) => text.version() != *was,
                    (Content::Binary { hash, .. }, BaseContent::Binary(was)) => hash != was,
                    _ => true,
                };
                if is_changed {
                    // Someone deleted it, but there is work in ours. It stays
                    // as a new file.
                    self.files.remove(id);
                } else {
                    self.take_removal(*id)?;
                }
            }
            for path in offline.folders.difference(&offline.seen_folders) {
                // Deleted by others meanwhile.
                if self.folders.contains(path) {
                    self.take_folder(path.clone(), false)?;
                }
            }
            news = offline.news;
            for id in offline.renamed {
                if let Some(file) = self.files.get(&id) {
                    let path = file.path.clone();
                    news.push(Message::Moved { id, path });
                }
            }
        }
        self.write_files(&BTreeSet::new())?;
        if self.is_viewer {
            news.clear();
        } else {
            news = self.telling(news);
            news.extend(self.read_files(&BTreeSet::new())?);
        }
        self.save(false)?;
        Ok(news)
    }

    fn take_new(&mut self, message: Message) -> Result<Taken> {
        if self.unconfirmed.is_outdated(&message) {
            return Ok(Taken::default());
        }
        match message {
            Message::Text { id, path, snapshot } => self.take_text(id, path, snapshot),
            Message::Binary {
                id,
                path,
                base,
                content,
            } => self.take_binary(id, path, base, content),
            Message::Update { id, update } => self.take_update(id, update),
            Message::Moved { id, path } => self.take_move(id, &path),
            Message::Removed { id } => self.take_removal(id),
            Message::Folder { path, is_there } => self.take_folder(path, is_there),
            _ => Ok(Taken::default()),
        }
    }

    fn take_text(&mut self, id: FileId, path: String, snapshot: Vec<u8>) -> Result<Taken> {
        if self.files.contains_key(&id) {
            return self.take_update(id, snapshot);
        }
        let text = SharedText::from_snapshot(&snapshot)?;
        let mut taken = Taken::default();
        let new = text.text();
        let is_there = self.has_unknown(&path, |it| {
            TextFile::open(it).is_ok_and(|(_, text)| text == new)
        });
        let actual = if is_there {
            path.clone()
        } else {
            let actual = self.make_room(id, &path, &mut taken)?;
            TextFile::missing(self.root.join(&actual)).save(&new)?;
            actual
        };
        let content = Content::Text {
            text,
            unwritten: false,
        };
        self.insert(id, actual.clone(), content);
        taken.changes.push(Change::Files);
        self.announce(id, &actual, &mut taken);
        if self.is_host {
            taken.relay.push(Message::Text {
                id,
                path: actual,
                snapshot,
            });
        }
        Ok(taken)
    }

    fn take_binary(
        &mut self,
        id: FileId,
        path: String,
        base: Option<Hash>,
        content: Vec<u8>,
    ) -> Result<Taken> {
        let mut taken = Taken::default();
        let hash = hash_of(&content);
        if let Some(file) = self.files.get(&id) {
            let Content::Binary { hash: known, .. } = file.content else {
                return Ok(taken);
            };
            let place = self.root.join(&file.path);
            self.check_folders(&file.path)?;
            // The disk may have a version that we did not notice yet.
            let disk = fs::read(&place).ok().map(|it| hash_of(&it));
            let is_ours = disk.is_some_and(|disk| disk != known && disk != hash);
            if self.is_host && known != hash && (base != Some(known) || is_ours) {
                // Two people replaced it. Both versions stay.
                let mut other = self.take_binary(new_id()?, path, None, content)?;
                other.reply.clone_from(&other.relay);
                return Ok(other);
            }
            if is_ours {
                fs::rename(&place, free_place(&place, |_| true))?;
            }
            if disk != Some(hash) {
                fs::write(&place, &content)?;
            }
            let path = file.path.clone();
            let stamp = stamp_of(&place);
            self.insert(id, path.clone(), Content::Binary { hash, stamp });
            taken.changes.push(Change::Files);
            if self.is_host {
                taken.relay.push(Message::Binary {
                    id,
                    path,
                    base,
                    content,
                });
            }
            return Ok(taken);
        }
        if base.is_some() {
            // It was deleted meanwhile. The host keeps the new version as
            // another file, and guests hear about that.
            if self.is_host {
                taken = self.take_binary(new_id()?, path, None, content)?;
                taken.reply.clone_from(&taken.relay);
            }
            return Ok(taken);
        }
        let is_there = self.has_unknown(&path, |it| fs::read(it).is_ok_and(|it| it == content));
        let actual = if is_there {
            path.clone()
        } else {
            let actual = self.make_room(id, &path, &mut taken)?;
            fs::write(self.root.join(&actual), &content)?;
            actual
        };
        let place = self.root.join(&actual);
        let stamp = stamp_of(&place);
        self.insert(id, actual.clone(), Content::Binary { hash, stamp });
        taken.changes.push(Change::Files);
        self.announce(id, &actual, &mut taken);
        if self.is_host {
            taken.relay.push(Message::Binary {
                id,
                path: actual,
                base: None,
                content,
            });
        }
        Ok(taken)
    }

    fn take_update(&mut self, id: FileId, update: Vec<u8>) -> Result<Taken> {
        let mut taken = Taken::default();
        let file = self.files.get_mut(&id);
        // Deleted files still get changes from those who do not know yet.
        let Some(Content::Text { text, unwritten }) = file.map(|it| &mut it.content) else {
            return Ok(taken);
        };
        let before = text.version();
        text.import(&update)?;
        if text.version() != before {
            *unwritten = true;
            if self.is_host {
                let update = update.clone();
                taken.relay.push(Message::Update { id, update });
            }
            taken.changes.push(Change::Text { id, update });
        }
        Ok(taken)
    }

    fn take_move(&mut self, id: FileId, path: &str) -> Result<Taken> {
        let mut taken = Taken::default();
        let Some(old) = self.files.get(&id).map(|it| it.path.clone()) else {
            return Ok(taken);
        };
        let mut actual = old.clone();
        if old != path {
            actual = self.make_room(id, path, &mut taken)?;
            let (from, to) = (self.root.join(&old), self.root.join(&actual));
            if from.exists() {
                rename(&from, &to)?;
            }
            if let Some(file) = self.files.get_mut(&id) {
                file.path.clone_from(&actual);
            }
            // Now that the file is no longer counted there.
            self.tidy_folders(&from);
            taken.changes.push(Change::Moved { from, to });
        }
        if self.is_host {
            // The sender needs it too: others may have renamed it meanwhile.
            let message = Message::Moved { id, path: actual };
            taken.relay.push(message.clone());
            taken.reply.push(message);
        }
        Ok(taken)
    }

    fn take_removal(&mut self, id: FileId) -> Result<Taken> {
        let mut taken = Taken::default();
        // The trash should get the last version.
        self.write_file(id)?;
        let Some(file) = self.files.remove(&id) else {
            return Ok(taken);
        };
        let place = self.root.join(&file.path);
        if self.is_host {
            taken.relay.push(Message::Removed { id });
        }
        if place.exists() {
            if let Err(error) = (self.discard)(&place) {
                // It must not come back as a new file.
                self.leftovers.insert(place);
                let name = file.path;
                return Err(error).context(format!("{name} was deleted, but is still here"));
            }
            self.tidy_folders(&place);
        }
        taken.changes.push(Change::Removed(place));
        Ok(taken)
    }

    fn insert(&mut self, id: FileId, path: String, content: Content) {
        self.leftovers.remove(&self.root.join(&path));
        let snapshot = None;
        self.files.insert(
            id,
            File {
                path,
                content,
                snapshot,
            },
        );
    }

    /// Tells the sender what their new file is called. Even if nothing changed:
    /// they may have moved it out of the way of another one meanwhile.
    fn announce(&self, id: FileId, path: &str, taken: &mut Taken) {
        if self.is_host {
            let path = path.to_string();
            taken.reply.push(Message::Moved { id, path });
        }
    }

    /// Makes sure that a file can be written at `path`, or at the free name that
    /// this returns. The host gives out free names; guests obey, and move their
    /// own files out of the way.
    fn make_room(&mut self, id: FileId, path: &str, taken: &mut Taken) -> Result<String> {
        self.check_folders(path)?;
        let place = self.root.join(path);
        let lower = path.to_lowercase();
        let holder = |is_same: &dyn Fn(&str) -> bool| {
            let mut files = self.files.iter();
            files.find(|(_, it)| is_same(&it.path)).map(|(id, _)| *id)
        };
        // Some systems ignore case. The host gives out no names that differ only
        // in that, but may have such files itself.
        let is_taken = fs::symlink_metadata(&place).is_ok();
        let holder = holder(&|it| it == path).or_else(|| {
            let holder = holder(&|it| it.to_lowercase() == lower);
            holder.filter(|holder| *holder == id || self.is_host || is_taken)
        });
        // A file can be in its own way.
        if holder == Some(id) {
            return Ok(path.to_string());
        }
        if holder.is_none() && !is_taken {
            fs::create_dir_all(place.parent().context("no folder")?)?;
            return Ok(path.to_string());
        }
        let free = free_place(&place, |free| {
            let name = self.name_of(free).map(|it| it.to_lowercase());
            let mut files = self.files.values();
            !files.any(|it| Some(it.path.to_lowercase()) == name)
        });
        let name = self.name_of(&free).context("no free name")?;
        if self.is_host {
            return Ok(name);
        }
        if let Some(file) = holder.and_then(|it| self.files.get_mut(&it)) {
            // The host is about to tell its name.
            let from = self.root.join(&file.path);
            if from.exists() {
                fs::rename(&from, &free)?;
            }
            file.path = name;
            taken.changes.push(Change::Moved { from, to: free });
        } else {
            fs::rename(&place, &free)?;
        }
        Ok(path.to_string())
    }

    /// Whether a file is on disk already, but not shared. That happens when
    /// joining was interrupted.
    fn has_unknown(&self, path: &str, is_same: impl Fn(&Path) -> bool) -> bool {
        self.check_folders(path).is_ok()
            && !self.files.values().any(|it| it.path == path)
            && is_same(&self.root.join(path))
    }

    /// Refuses names that lead out of the project.
    fn check_folders(&self, path: &str) -> Result<()> {
        ensure!(is_safe_path(path), "someone sent an unsafe file name");
        let mut folder = self.root.clone();
        for part in path.split('/') {
            folder.push(part);
            let is_link = fs::symlink_metadata(&folder).is_ok_and(|it| it.is_symlink());
            ensure!(!is_link, "{path} is behind a link, which is not shared");
        }
        Ok(())
    }

    /// Removes folders that have nothing left in them, unless they are
    /// shared themselves.
    fn tidy_folders(&self, gone: &Path) {
        for folder in gone.ancestors().skip(1) {
            if folder == self.root || self.is_in_use(folder) || remove_empty(folder).is_err() {
                break;
            }
        }
    }

    /// Whether a shared file or folder is in `folder`, or is it.
    fn is_in_use(&self, folder: &Path) -> bool {
        let files = self.files.values().map(|it| &it.path);
        let mut paths = files.chain(&self.folders);
        paths.any(|it| self.root.join(it).starts_with(folder))
    }

    /// Someone made an empty folder, or deleted a shared one.
    fn take_folder(&mut self, path: String, is_there: bool) -> Result<Taken> {
        let mut taken = Taken::default();
        self.check_folders(&path)?;
        let place = self.root.join(&path);
        if is_there {
            let is_file = fs::symlink_metadata(&place).is_ok_and(|it| !it.is_dir());
            if is_file || self.files.values().any(|it| it.path == path) {
                // A file has that name. The folder is not made.
                return Ok(taken);
            }
            fs::create_dir_all(&place)?;
            if self.folders.insert(path.clone()) {
                taken.changes.push(Change::Files);
            }
        } else if self.folders.remove(&path) {
            // Only if nothing else is in it: files in it go their own way.
            if !self.is_in_use(&place) && remove_empty(&place).is_ok() {
                self.tidy_folders(&place);
                taken.changes.push(Change::Removed(place));
            }
        }
        if self.is_host {
            let message = Message::Folder { path, is_there };
            taken.relay.push(message.clone());
            taken.reply.push(message);
        }
        Ok(taken)
    }

    /// Remembers what a guest is about to tell the host.
    fn telling(&mut self, messages: Vec<Message>) -> Vec<Message> {
        if !self.is_host {
            self.unconfirmed.told(&messages);
        }
        messages
    }

    /// The user renamed a file or folder, which is done on disk already.
    /// Returns what the others have to know.
    pub fn moved(&mut self, old: &Path, new: &Path) -> Vec<Message> {
        let mut messages = self.left_empty(old);
        for (path, is_there) in self.folders_in(old) {
            let place = self.root.join(&path);
            let rest = place.strip_prefix(old).unwrap_or(Path::new(""));
            let to = if rest.as_os_str().is_empty() {
                new.to_path_buf()
            } else {
                new.join(rest)
            };
            self.folders.remove(&path);
            messages.push(Message::Folder { path, is_there });
            if let Some(path) = self.name_of(&to) {
                self.folders.insert(path.clone());
                messages.push(Message::Folder {
                    path,
                    is_there: true,
                });
            }
        }
        for id in self.ids_in(old) {
            let Some(from) = self.location(id) else {
                continue;
            };
            let rest = from.strip_prefix(old).unwrap_or(Path::new(""));
            // Joining an empty path would add a slash.
            let to = if rest.as_os_str().is_empty() {
                new.to_path_buf()
            } else {
                new.join(rest)
            };
            match self.name_of(&to) {
                Some(path) => {
                    if let Some(file) = self.files.get_mut(&id) {
                        file.path.clone_from(&path);
                    }
                    messages.push(Message::Moved { id, path });
                }
                // For example, it is hidden now.
                None => {
                    self.files.remove(&id);
                    messages.push(Message::Removed { id });
                }
            }
        }
        self.telling(messages)
    }

    /// The user deleted a file or folder.
    pub fn removed(&mut self, path: &Path) -> Vec<Message> {
        let mut messages = self.left_empty(path);
        for id in self.ids_in(path) {
            self.files.remove(&id);
            messages.push(Message::Removed { id });
        }
        for (path, is_there) in self.folders_in(path) {
            self.folders.remove(&path);
            messages.push(Message::Folder { path, is_there });
        }
        self.telling(messages)
    }

    /// Shared folders that are `path` or in it, to tell that they are gone.
    fn folders_in(&self, path: &Path) -> Vec<(String, bool)> {
        let folders = self.folders.iter();
        let folders = folders.filter(|it| self.root.join(it).starts_with(path));
        folders.map(|it| (it.clone(), false)).collect()
    }

    /// The folder that `gone` leaves empty stays, also for the others, who
    /// would otherwise tidy it away.
    fn left_empty(&mut self, gone: &Path) -> Vec<Message> {
        let Some(folder) = gone.parent().filter(|it| *it != self.root) else {
            return Vec::new();
        };
        let is_empty = folder.is_dir() && scan(folder).is_empty();
        let name = self.name_of(folder).filter(|_| is_empty);
        let Some(path) = name.filter(|it| !self.folders.contains(it)) else {
            return Vec::new();
        };
        self.folders.insert(path.clone());
        vec![Message::Folder {
            path,
            is_there: true,
        }]
    }

    fn ids_in(&self, path: &Path) -> Vec<FileId> {
        let files = self.files.iter();
        files
            .filter(|(_, it)| self.root.join(&it.path).starts_with(path))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Makes sure that a file gets written, now that no editor does that.
    pub fn closed(&mut self, id: FileId) {
        if let Some(Content::Text { unwritten, .. }) =
            self.files.get_mut(&id).map(|it| &mut it.content)
        {
            *unwritten = true;
        }
    }

    /// Records what was typed in an editor that has a copy of the text.
    /// Returns it for the others, or `None` if it is not new.
    pub fn record(&mut self, id: FileId, editor: &SharedText) -> Result<Option<Message>> {
        let Some(Content::Text { text, .. }) = self.files.get_mut(&id).map(|it| &mut it.content)
        else {
            return Ok(None);
        };
        let Some(update) = editor.news_for(&text.version())? else {
            return Ok(None);
        };
        text.import(&update)?;
        Ok(Some(Message::Update { id, update }))
    }

    /// Writes changed texts, except `open` ones: their editor does that.
    /// Returns whether there were any.
    pub fn write_files(&mut self, open: &BTreeSet<FileId>) -> Result<bool> {
        let ids: Vec<_> = self.files.keys().copied().collect();
        let mut wrote = false;
        for id in ids {
            if !open.contains(&id) {
                wrote |= self.write_file(id)?;
            }
        }
        Ok(wrote)
    }

    fn write_file(&mut self, id: FileId) -> Result<bool> {
        let Some(file) = self.files.get(&id) else {
            return Ok(false);
        };
        let Content::Text {
            text,
            unwritten: true,
        } = &file.content
        else {
            return Ok(false);
        };
        self.check_folders(&file.path)?;
        let place = self.root.join(&file.path);
        // Opening it finds out about its line endings.
        let target = match TextFile::open(&place) {
            Ok((target, _)) => target,
            Err(_) => {
                fs::create_dir_all(place.parent().context("no folder")?)?;
                TextFile::missing(place)
            }
        };
        target.save(&text.text())?;
        if let Some(Content::Text { unwritten, .. }) =
            self.files.get_mut(&id).map(|it| &mut it.content)
        {
            *unwritten = false;
        }
        Ok(true)
    }

    /// For those who only view: brings back the shared text of files that other
    /// programs changed, except `open` ones. The changed file stays under a
    /// new name.
    pub fn set_changes_aside(&mut self, open: &BTreeSet<FileId>) -> Result<()> {
        for (id, file) in &mut self.files {
            let Content::Text { unwritten, text } = &mut file.content else {
                continue;
            };
            let place = self.root.join(&file.path);
            if *unwritten || open.contains(id) {
                continue;
            }
            if let Ok((_, disk)) = TextFile::open(&place)
                && disk != text.text()
            {
                fs::rename(&place, free_place(&place, |_| true))?;
                *unwritten = true;
            }
        }
        Ok(())
    }

    /// Takes over new files, and what other programs did to files that are not
    /// `open`. Returns it for the others.
    ///
    /// A file that another program removed stays in the session: it may be
    /// about to write it again.
    pub fn read_files(&mut self, open: &BTreeSet<FileId>) -> Result<Vec<Message>> {
        let mut messages = Vec::new();
        // A folder that is gone, as on a disk taken out, says nothing about
        // its files.
        if !self.root.is_dir() {
            return Ok(messages);
        }
        // Files that other programs renamed or deleted.
        let mut missing = Vec::new();
        for (id, file) in &mut self.files {
            let place = self.root.join(&file.path);
            let is_gone = || fs::symlink_metadata(&place).is_err();
            match &mut file.content {
                Content::Text { unwritten, .. } if *unwritten || open.contains(id) => {}
                Content::Text { text, .. } => {
                    let Ok((_, disk)) = TextFile::open(&place) else {
                        if is_gone() {
                            missing.push(*id);
                        }
                        continue;
                    };
                    let before = text.version();
                    if text.replace(&disk)? {
                        messages.push(Message::Update {
                            id: *id,
                            update: text.updates_since(&before)?,
                        });
                    }
                }
                Content::Binary { hash, stamp } => {
                    let now = stamp_of(&place);
                    // Without a stamp it never was on disk here.
                    if now.is_none() && stamp.is_some() && !open.contains(id) && is_gone() {
                        missing.push(*id);
                        continue;
                    }
                    let is_same = now == *stamp && !now.is_some_and(is_recent);
                    if now.is_none() || is_same || now.is_some_and(|it| it.1 > MAX_FILE) {
                        continue;
                    }
                    let Ok(content) = fs::read(&place) else {
                        continue;
                    };
                    *stamp = now;
                    let base = std::mem::replace(hash, hash_of(&content));
                    if *hash != base {
                        messages.push(Message::Binary {
                            id: *id,
                            path: file.path.clone(),
                            base: Some(base),
                            content,
                        });
                    }
                }
            }
        }
        // Folders that came or went.
        let gone: Vec<_> = self
            .folders
            .iter()
            .filter(|it| !self.root.join(it).is_dir())
            .cloned()
            .collect();
        for path in gone {
            self.folders.remove(&path);
            let is_there = false;
            messages.push(Message::Folder { path, is_there });
        }
        let known: BTreeSet<_> = self.files.values().map(|it| it.path.clone()).collect();
        for (path, _) in self.folders_on_disk() {
            if !known.contains(&path) && self.folders.insert(path.clone()) {
                let is_there = true;
                messages.push(Message::Folder { path, is_there });
            }
        }
        for (path, place) in self.files_on_disk() {
            if known.contains(&path) || self.leftovers.contains(&place) {
                continue;
            }
            let Some((content, bytes)) = read(&place)? else {
                continue;
            };
            // The same content under another name: renamed.
            let renamed = missing.iter().position(|id| {
                let file = &self.files[id];
                is_same(&file.content, &content)
            });
            if let Some(at) = renamed {
                let id = missing.remove(at);
                if let Some(file) = self.files.get_mut(&id) {
                    file.path.clone_from(&path);
                }
                messages.push(Message::Moved { id, path });
                continue;
            }
            let id = new_id()?;
            messages.push(match &content {
                Content::Text { text, .. } => Message::Text {
                    id,
                    path: path.clone(),
                    snapshot: text.snapshot()?,
                },
                Content::Binary { .. } => Message::Binary {
                    id,
                    path: path.clone(),
                    base: None,
                    content: bytes,
                },
            });
            self.insert(id, path, content);
        }
        for id in missing {
            self.files.remove(&id);
            messages.push(Message::Removed { id });
        }
        Ok(self.telling(messages))
    }
}

/// What is in a folder where systems left only their own files, and nobody
/// keeps anything. `None` if there is something else.
fn only_clutter(folder: &Path) -> Option<Vec<PathBuf>> {
    const CLUTTER: [&str; 4] = [".DS_Store", "Thumbs.db", "desktop.ini", ".directory"];
    // Empty files that keep a folder in Git.
    const KEEPERS: [&str; 2] = [".gitkeep", ".keep"];
    let entries = fs::read_dir(folder).ok()?;
    entries
        .map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let is = |names: &[&str]| names.iter().any(|it| name.eq_ignore_ascii_case(it));
            let metadata = entry.metadata().ok()?;
            let is_clutter = is(&CLUTTER) || is(&KEEPERS) && metadata.len() == 0;
            (is_clutter && metadata.is_file()).then(|| entry.path())
        })
        .collect()
}

/// Removes a folder that has nothing in it but what systems left there.
fn remove_empty(folder: &Path) -> io::Result<()> {
    for file in only_clutter(folder).unwrap_or_default() {
        fs::remove_file(file)?;
    }
    fs::remove_dir(folder)
}

/// Empty texts are never the same: there may be many.
fn is_same(a: &Content, b: &Content) -> bool {
    match (a, b) {
        (Content::Text { text: a, .. }, Content::Text { text: b, .. }) => {
            let a = a.text();
            !a.is_empty() && a == b.text()
        }
        (Content::Binary { hash: a, .. }, Content::Binary { hash: b, .. }) => a == b,
        _ => false,
    }
}

/// Reads a new file, and returns its bytes unless it is text. `None` if it
/// cannot be read.
fn read(file: &Path) -> Result<Option<(Content, Vec<u8>)>> {
    if let Ok((_, text)) = TextFile::open(file)
        && !text.contains('\0')
    {
        let content = Content::Text {
            text: SharedText::new(&text)?,
            unwritten: false,
        };
        return Ok(Some((content, Vec::new())));
    }
    let stamp = stamp_of(file);
    Ok(fs::read(file).ok().map(|bytes| {
        let hash = hash_of(&bytes);
        (Content::Binary { hash, stamp }, bytes)
    }))
}

/// Also renames `a.tex` to `A.tex` on disks where those are the same name. Some
/// systems do nothing then.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let lower = |it: &Path| it.to_string_lossy().to_lowercase();
    if from != to && lower(from) == lower(to) && fs::symlink_metadata(to).is_ok() {
        let between = free_place(from, |_| true);
        fs::rename(from, &between)?;
        return fs::rename(between, to);
    }
    fs::rename(from, to)
}

fn new_id() -> Result<FileId> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).context("no random numbers")?;
    Ok(FileId::from_le_bytes(bytes))
}

fn hash_of(content: &[u8]) -> Hash {
    Sha256::digest(content).into()
}

/// Whether the file changed so lately that another change of the same size
/// may have the same time: Windows counts time in steps of some
/// milliseconds. Such files are compared by their content.
fn is_recent(stamp: Stamp) -> bool {
    stamp
        .0
        .elapsed()
        .map_or(true, |it| it < Duration::from_secs(2))
}

fn stamp_of(file: &Path) -> Option<Stamp> {
    let metadata = fs::metadata(file).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// `a/plot.png` becomes `a/plot 2.png`, or the next number that is free.
fn free_place(place: &Path, is_free: impl Fn(&Path) -> bool) -> PathBuf {
    let stem = place.file_stem().unwrap_or_default().to_string_lossy();
    let end = place.extension();
    let end = end.map_or(String::new(), |it| format!(".{}", it.to_string_lossy()));
    (2u64..)
        .map(|number| place.with_file_name(format!("{stem} {number}{end}")))
        .find(|it| fs::symlink_metadata(it).is_err() && is_free(it))
        .expect("some number is free")
}

/// Whether a path from someone else stays in the project on every system, and
/// is not one of the hidden files that other programs obey.
pub fn is_safe_path(path: &str) -> bool {
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul"];
    !path.is_empty()
        && path.len() < 1000
        && path.split('/').all(|part| {
            let stem = part.split('.').next().unwrap_or(part).to_lowercase();
            let is_device = RESERVED.contains(&stem.as_str())
                || (stem.len() == 4
                    && (stem.starts_with("com") || stem.starts_with("lpt"))
                    && stem.ends_with(|it: char| it.is_ascii_digit()));
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(['.', ' '])
                && !part.contains(|it: char| it.is_control() || "\\:*?\"<>|".contains(it))
                && !is_device
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_lead_elsewhere_are_refused() {
        for path in ["main.tex", "a b/ü.typ", "img/x.png", "concept.tex"] {
            assert!(is_safe_path(path), "{path}");
        }
        for path in [
            "",
            "/etc/passwd",
            "../a",
            "a/../b",
            "a//b",
            ".git/config",
            "a/.latexmkrc",
            "C:\\a",
            "a\\b",
            "c:a",
            "nul",
            "COM1.txt",
            "a. ",
            "a\n",
        ] {
            assert!(!is_safe_path(path), "{path:?}");
        }
    }

    const NONE: BTreeSet<FileId> = BTreeSet::new();

    fn copy(folder: &Path, is_host: bool) -> SharedProject {
        let mut copy = if is_host {
            SharedProject::share(folder, &[], None).unwrap()
        } else {
            SharedProject::empty(folder.to_path_buf())
        };
        copy.discard = |path| fs::remove_file(path);
        copy
    }

    /// A host and two guests, with messages that are under way.
    struct Trio {
        folders: Vec<tempfile::TempDir>,
        copies: Vec<SharedProject>,
        to_host: Vec<(usize, Message)>,
        to_guest: [Vec<Message>; 3],
    }

    impl Trio {
        fn new(fill: impl Fn(&Path)) -> Self {
            let folders: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
            fill(folders[0].path());
            let copies: Vec<_> = (0..3).map(|it| copy(folders[it].path(), it == 0)).collect();
            let mut this = Self {
                folders,
                copies,
                to_host: Vec::new(),
                to_guest: Default::default(),
            };
            let mut all = this.copies[0].text_messages().unwrap();
            for id in this.copies[0].binaries() {
                let content = fs::read(this.copies[0].location(id).unwrap()).unwrap();
                all.extend(this.copies[0].binary_message(id, content));
            }
            this.to_guest = [Vec::new(), all.clone(), all];
            this.settle();
            this
        }

        fn file(&self, who: usize, name: &str) -> PathBuf {
            self.folders[who].path().join(name)
        }

        /// The name that a file really has where `a.tex` and `A.tex` are the
        /// same one. Users pick files by that.
        fn real_name(&self, who: usize, name: &str) -> String {
            let path = self.file(who, name);
            let names = fs::read_dir(path.parent().unwrap()).into_iter().flatten();
            let names = names.map(|it| it.unwrap().file_name().into_string().unwrap());
            let wanted = path.file_name().unwrap().to_str().unwrap();
            let names: Vec<_> = names.collect();
            if !path.exists() || names.iter().any(|it| it == wanted) {
                return name.to_string();
            }
            let real = names.iter().find(|it| it.eq_ignore_ascii_case(wanted));
            name.replace(wanted, real.unwrap())
        }

        fn send(&mut self, who: usize, messages: Vec<Message>) {
            if who == 0 {
                self.to_guest[1].extend(messages.clone());
                self.to_guest[2].extend(messages);
            } else {
                let messages = messages.into_iter().map(|it| (who, it));
                self.to_host.extend(messages);
            }
        }

        fn look(&mut self, who: usize) {
            let news = self.copies[who].read_files(&NONE).unwrap();
            self.send(who, news);
        }

        fn rename(&mut self, who: usize, old: &str, new: &str) {
            let (old, new) = (self.file(who, old), self.file(who, new));
            fs::rename(&old, &new).unwrap();
            let news = self.copies[who].moved(&old, &new);
            self.send(who, news);
        }

        fn delete(&mut self, who: usize, name: &str) {
            let file = self.file(who, name);
            fs::remove_file(&file).unwrap();
            let news = self.copies[who].removed(&file);
            self.send(who, news);
        }

        fn deliver_one(&mut self, to: usize) {
            if to == 0 {
                if !self.to_host.is_empty() {
                    let (from, message) = self.to_host.remove(0);
                    let taken = self.copies[0].take(message).unwrap();
                    self.to_guest[from].extend(taken.reply);
                    self.to_guest[3 - from].extend(taken.relay);
                }
            } else if !self.to_guest[to].is_empty() {
                let message = self.to_guest[to].remove(0);
                let taken = self.copies[to].take(message).unwrap();
                assert!(taken.reply.is_empty() && taken.relay.is_empty());
            }
        }

        /// Delivers everything and returns the files, which all must agree on.
        fn settle(&mut self) -> Vec<(String, String)> {
            while !self.to_host.is_empty() || self.to_guest.iter().any(|it| !it.is_empty()) {
                for who in 0..3 {
                    self.deliver_one(who);
                }
            }
            let state = |copy: &mut SharedProject| -> Vec<(String, String)> {
                copy.write_files(&NONE).unwrap();
                assert_eq!(copy.read_files(&NONE).unwrap(), []);
                let files = copy.files_on_disk().into_iter();
                let read = |it: PathBuf| String::from_utf8_lossy(&fs::read(it).unwrap()).into();
                let mut state: Vec<_> = files.map(|(name, place)| (name, read(place))).collect();
                let folders = copy.folders_on_disk().into_iter();
                state.extend(folders.map(|(name, _)| (format!("{name}/"), String::new())));
                state
            };
            let states: Vec<_> = self.copies.iter_mut().map(state).collect();
            assert_eq!(states[0], states[1]);
            assert_eq!(states[0], states[2]);
            states[0].clone()
        }
    }

    fn files(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        let expected = expected.iter();
        expected
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn everyone_can_add_rename_and_delete() {
        let mut trio = Trio::new(|folder| {
            fs::create_dir(folder.join("parts")).unwrap();
            fs::write(folder.join("main.tex"), "main").unwrap();
            fs::write(folder.join("parts/a.tex"), "a").unwrap();
            fs::write(folder.join("parts/b.tex"), "b").unwrap();
            fs::write(folder.join("x.png"), "\0one").unwrap();
            fs::write(folder.join(".secret"), "no").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("/etc/hostname", folder.join("link.txt")).unwrap();
        });
        assert!(!trio.file(1, ".secret").exists() && !trio.file(1, "link.txt").exists());

        fs::write(trio.file(1, "new.tex"), "new").unwrap();
        fs::write(trio.file(1, "x.png"), "\0two!").unwrap();
        trio.look(1);
        trio.rename(2, "parts", "chapters");
        trio.delete(0, "main.tex");
        let state = trio.settle();
        let expected = [
            ("chapters/a.tex", "a"),
            ("chapters/b.tex", "b"),
            ("new.tex", "new"),
            ("x.png", "\0two!"),
        ];
        assert_eq!(state, files(&expected));
        assert!(!trio.file(0, "parts").exists() && !trio.file(1, "parts").exists());
    }

    #[test]
    fn empty_folders_are_shared() {
        let mut trio = Trio::new(|folder| {
            fs::write(folder.join("main.tex"), "main").unwrap();
            fs::create_dir_all(folder.join("figures/old")).unwrap();
            fs::create_dir(folder.join("parts")).unwrap();
            fs::write(folder.join("parts/a.tex"), "a").unwrap();
        });
        assert!(trio.file(2, "figures/old").is_dir());
        // Made by a guest, and by two at once.
        fs::create_dir(trio.file(1, "data")).unwrap();
        fs::create_dir(trio.file(1, "notes")).unwrap();
        fs::create_dir(trio.file(2, "notes")).unwrap();
        trio.look(1);
        trio.look(2);
        let state = trio.settle();
        assert_eq!(
            state,
            files(&[
                ("main.tex", "main"),
                ("parts/a.tex", "a"),
                ("data/", ""),
                ("figures/old/", ""),
                ("notes/", ""),
            ])
        );
        // The last file of a folder deleted, folders renamed and deleted in Ream.
        trio.delete(2, "parts/a.tex");
        trio.rename(1, "figures", "pictures");
        let gone = trio.file(0, "data");
        fs::remove_dir(&gone).unwrap();
        let news = trio.copies[0].removed(&gone);
        trio.send(0, news);
        assert_eq!(
            trio.settle(),
            files(&[
                ("main.tex", "main"),
                ("notes/", ""),
                ("parts/", ""),
                ("pictures/old/", ""),
            ])
        );
        // A file in a shared folder, and that folder deleted with it.
        fs::write(trio.file(1, "notes/one.tex"), "one").unwrap();
        trio.look(1);
        trio.settle();
        let notes = trio.file(2, "notes");
        fs::remove_dir_all(&notes).unwrap();
        let news = trio.copies[2].removed(&notes);
        trio.send(2, news);
        assert_eq!(
            trio.settle(),
            files(&[("main.tex", "main"), ("parts/", ""), ("pictures/old/", "")])
        );
    }

    #[test]
    fn renames_and_deletions_by_other_programs_are_passed_on() {
        let mut trio = Trio::new(|folder| {
            fs::write(folder.join("main.tex"), "main").unwrap();
            fs::write(folder.join("old.tex"), "old").unwrap();
            fs::write(folder.join("x.png"), "\0one").unwrap();
            fs::write(folder.join("gone.tex"), "gone").unwrap();
        });
        // Another program, at a guest, renames a text and an image.
        fs::rename(trio.file(1, "old.tex"), trio.file(1, "new.tex")).unwrap();
        fs::rename(trio.file(1, "x.png"), trio.file(1, "y.png")).unwrap();
        // And at the host one is deleted.
        fs::remove_file(trio.file(0, "gone.tex")).unwrap();
        trio.look(1);
        trio.look(0);
        assert!(
            trio.to_host
                .iter()
                .any(|it| matches!(it.1, Message::Moved { .. }))
        );
        assert_eq!(
            trio.settle(),
            files(&[("main.tex", "main"), ("new.tex", "old"), ("y.png", "\0one")])
        );
        // A folder that is away takes nothing with it.
        let folder = trio.file(2, "");
        let away = folder.with_extension("away");
        fs::rename(&folder, &away).unwrap();
        trio.look(2);
        fs::rename(&away, &folder).unwrap();
        assert_eq!(trio.settle().len(), 3);
    }

    #[test]
    fn crossing_changes_end_the_same_for_everyone() {
        let fill = |folder: &Path| {
            fs::write(folder.join("a.tex"), "a").unwrap();
            fs::write(folder.join("b.tex"), "b").unwrap();
            fs::write(folder.join("x.png"), "\0").unwrap();
        };
        // The same file gets three names.
        let mut trio = Trio::new(fill);
        trio.rename(0, "a.tex", "c.tex");
        trio.rename(1, "a.tex", "d.tex");
        trio.rename(2, "a.tex", "e.tex");
        trio.rename(2, "e.tex", "f.tex");
        assert_eq!(trio.settle().len(), 3);

        // Two files get the same name, and one that is deleted gets a new one.
        let mut trio = Trio::new(fill);
        trio.rename(1, "a.tex", "c.tex");
        trio.rename(2, "b.tex", "c.tex");
        trio.delete(0, "x.png");
        trio.rename(2, "x.png", "y.png");
        let state = trio.settle();
        assert_eq!(state, files(&[("c 2.tex", "b"), ("c.tex", "a")]));

        // Everyone makes a file with the same name.
        let mut trio = Trio::new(fill);
        for who in 0..3 {
            fs::write(trio.file(who, "new.tex"), format!("by {who}")).unwrap();
            trio.look(who);
        }
        let state = trio.settle();
        let texts: BTreeSet<_> = state.iter().map(|it| it.1.as_str()).collect();
        assert!(["by 0", "by 1", "by 2"].iter().all(|it| texts.contains(it)));

        // An image is replaced by two people, and typing meets a rename.
        let mut trio = Trio::new(fill);
        for who in 1..3 {
            fs::write(trio.file(who, "x.png"), format!("\0by {who}")).unwrap();
            trio.look(who);
        }
        fs::write(trio.file(1, "a.tex"), "a typed").unwrap();
        trio.look(1);
        trio.rename(0, "a.tex", "z.tex");
        let state = trio.settle();
        let expected = [
            ("b.tex", "b"),
            ("x 2.png", "\0by 2"),
            ("x.png", "\0by 1"),
            ("z.tex", "a typed"),
        ];
        assert_eq!(state, files(&expected));
    }

    /// Only one guest changes things, so everyone must end with what that
    /// guest has. Everyone compares with the disk all the time, as the app
    /// does when files come and go, and systems leave hidden files behind.
    #[test]
    fn what_one_guest_does_stays_done() {
        const NAMES: [&str; 7] = [
            "a.tex",
            "d/a.tex",
            "d/b.tex",
            "e/a.tex",
            "d/f/c.tex",
            "g/x.png",
            "x.png",
        ];
        const FOLDERS: [&str; 6] = ["d", "e", "d/f", "g", "h", "e/i"];
        for seed in 1..=300u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut random = |below: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 20) as usize % below
            };
            let mut trio = Trio::new(|folder| {
                fs::create_dir_all(folder.join("d/f")).unwrap();
                for name in ["a.tex", "d/a.tex", "d/b.tex", "d/f/c.tex"] {
                    fs::write(folder.join(name), name).unwrap();
                }
            });
            let mut done = Vec::new();
            for step in 0..12 {
                // The Finder does this in each folder it shows.
                for who in 0..3 {
                    for folder in FOLDERS {
                        let folder = trio.file(who, folder);
                        if folder.is_dir() {
                            fs::write(folder.join(".DS_Store"), "x").unwrap();
                        }
                    }
                }
                let (name, other) = (NAMES[random(7)], NAMES[random(7)]);
                let (folder, new) = (FOLDERS[random(6)], FOLDERS[random(6)]);
                match random(6) {
                    0 => {
                        let file = trio.file(1, name);
                        fs::create_dir_all(file.parent().unwrap()).unwrap();
                        let start = if name.ends_with("png") { "\0" } else { "" };
                        fs::write(&file, format!("{start}{step}")).unwrap();
                        done.push(format!("write {name}"));
                    }
                    1 if trio.file(1, name).exists() && !trio.file(1, other).exists() => {
                        let place = trio.file(1, other);
                        if place.parent().unwrap().is_dir() {
                            trio.rename(1, name, other);
                            done.push(format!("rename {name} {other}"));
                        }
                    }
                    2 if trio.file(1, name).exists() => {
                        trio.delete(1, name);
                        done.push(format!("delete {name}"));
                    }
                    3 if !trio.file(1, folder).exists() => {
                        fs::create_dir_all(trio.file(1, folder)).unwrap();
                        done.push(format!("make {folder}"));
                    }
                    4 if trio.file(1, folder).is_dir()
                        && !trio.file(1, new).exists()
                        && !new.starts_with(folder)
                        && trio.file(1, new).parent().unwrap().is_dir() =>
                    {
                        trio.rename(1, folder, new);
                        done.push(format!("rename {folder}/ {new}/"));
                    }
                    5 if trio.file(1, folder).is_dir() => {
                        let place = trio.file(1, folder);
                        fs::remove_dir_all(&place).unwrap();
                        let news = trio.copies[1].removed(&place);
                        trio.send(1, news);
                        done.push(format!("delete {folder}/"));
                    }
                    _ => {}
                }
                trio.look(1);
                let wanted = list(&trio.copies[1]);
                for _ in 0..random(5) {
                    let who = random(3);
                    trio.deliver_one(who);
                    trio.look(who);
                    done.push(format!("deliver {who}"));
                    let now = list(&trio.copies[1]);
                    assert_eq!(now, wanted, "seed {seed}, on the way: {done:#?}");
                }
                if random(3) > 0 && step < 11 {
                    continue;
                }
                while !trio.to_host.is_empty() || trio.to_guest.iter().any(|it| !it.is_empty()) {
                    for who in 0..3 {
                        trio.deliver_one(who);
                        trio.look(who);
                    }
                }
                for (who, copy) in trio.copies.iter().enumerate() {
                    let found = list(copy);
                    assert_eq!(found, wanted, "seed {seed}, person {who}: {done:#?}");
                }
                done.push("all the same".into());
            }
        }
    }

    fn list(copy: &SharedProject) -> Vec<String> {
        let files = copy.files_on_disk().into_iter().map(|it| it.0);
        let folders = copy.folders_on_disk().into_iter();
        files.chain(folders.map(|it| it.0 + "/")).collect()
    }

    #[test]
    fn folders_with_hidden_files_do_not_come_back() {
        let mut trio = Trio::new(|folder| {
            fs::create_dir_all(folder.join("d/f")).unwrap();
            fs::create_dir(folder.join("g")).unwrap();
            for name in ["d/f/a.tex", "g/b.tex", "m.tex"] {
                fs::write(folder.join(name), name).unwrap();
            }
        });
        for name in ["d/.DS_Store", "d/f/.notes", "g/.DS_Store", "g/.mine"] {
            fs::write(trio.file(0, name), "kept").unwrap();
        }
        trio.rename(1, "d", "e");
        let gone = trio.file(1, "g");
        fs::remove_dir_all(&gone).unwrap();
        let news = trio.copies[1].removed(&gone);
        trio.send(1, news);
        let state = trio.settle();
        assert_eq!(
            state,
            files(&[("e/f/a.tex", "d/f/a.tex"), ("m.tex", "m.tex")])
        );
        // Hidden files that nobody else could see are kept, and only here.
        assert!(trio.file(0, "d/f/.notes").exists());
        assert!(trio.file(0, "g/.mine").exists());
        for (who, name) in [(1, "d"), (1, "g"), (2, "d"), (2, "g")] {
            assert!(!trio.file(who, name).exists());
        }
        // What systems leave behind does not keep a folder.
        fs::write(trio.file(0, "e/f/.DS_Store"), "x").unwrap();
        trio.rename(2, "e", "h");
        assert_eq!(trio.settle()[0].0, "h/f/a.tex");
        assert!(!trio.file(0, "e").exists());
    }

    #[test]
    fn random_changes_end_the_same_for_everyone() {
        const NAMES: [&str; 6] = ["a.tex", "b.tex", "A.tex", "d/a.tex", "d/x.png", "x.png"];
        for seed in 1..=300u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut random = |below: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 20) as usize % below
            };
            let mut trio = Trio::new(|folder| {
                fs::write(folder.join("a.tex"), "a").unwrap();
                fs::write(folder.join("x.png"), "\0").unwrap();
            });
            for step in 0..60 {
                let who = random(3);
                let (name, other) = (NAMES[random(6)], NAMES[random(6)]);
                let name = &trio.real_name(who, name);
                let exists = trio.file(who, name).exists();
                match random(10) {
                    0 | 1 => {
                        let start = if name.ends_with("png") { "\0" } else { "" };
                        let file = trio.file(who, name);
                        fs::create_dir_all(file.parent().unwrap()).unwrap();
                        trio.copies[who].write_files(&NONE).unwrap();
                        fs::write(file, format!("{start}{step} by {who}")).unwrap();
                        trio.look(who);
                    }
                    2 if exists && !trio.file(who, other).exists() => {
                        let folder = trio.file(who, other);
                        fs::create_dir_all(folder.parent().unwrap()).unwrap();
                        trio.rename(who, name, other);
                    }
                    3 if exists => trio.delete(who, name),
                    // Folders, empty or not.
                    4 => {
                        let folder = trio.file(who, ["d", "e", "e/f"][random(3)]);
                        if !folder.exists() {
                            trio.copies[who].write_files(&NONE).unwrap();
                            fs::create_dir_all(folder).unwrap();
                            trio.look(who);
                        }
                    }
                    5 => {
                        let (from, to) = (trio.file(who, "d"), trio.file(who, "e"));
                        if from.is_dir() && !to.exists() {
                            trio.copies[who].write_files(&NONE).unwrap();
                            fs::rename(&from, &to).unwrap();
                            let news = trio.copies[who].moved(&from, &to);
                            trio.send(who, news);
                        }
                    }
                    6 => {
                        let folder = trio.file(who, ["d", "e"][random(2)]);
                        if folder.is_dir() {
                            trio.copies[who].write_files(&NONE).unwrap();
                            fs::remove_dir_all(&folder).unwrap();
                            let news = trio.copies[who].removed(&folder);
                            trio.send(who, news);
                        }
                    }
                    _ => trio.deliver_one(random(3)),
                }
            }
            trio.settle();
        }
    }

    /// A host and a guest who meet again and again, each with a memory.
    struct Pair {
        folders: [tempfile::TempDir; 2],
        stores: [tempfile::TempDir; 2],
    }

    impl Pair {
        fn new() -> Self {
            let folder = || tempfile::tempdir().unwrap();
            Self {
                folders: [folder(), folder()],
                stores: [folder(), folder()],
            }
        }

        fn file(&self, who: usize, name: &str) -> PathBuf {
            self.folders[who].path().join(name)
        }

        /// Holds a session and returns the files that both have then.
        fn meet(&self, clean: bool) -> Vec<(String, String)> {
            let remove = |path: &Path| fs::remove_file(path);
            let (ours, theirs) = (self.folders[0].path(), self.folders[1].path());
            let store = |it: usize| Some(self.stores[it].path());
            let mut host = SharedProject::share(ours, &[], store(0)).unwrap();
            let new_folder = || Ok(theirs.to_path_buf());
            let mut guest = SharedProject::join(host.id(), store(1), new_folder).unwrap();
            (host.discard, guest.discard) = (remove, remove);
            let mut all = host.text_messages().unwrap();
            for id in host.binaries() {
                let content = fs::read(host.location(id).unwrap()).unwrap();
                all.extend(host.binary_message(id, content));
            }
            for message in all {
                guest.take(message).unwrap();
            }
            let mut to_host = guest.arrived().unwrap();
            while !to_host.is_empty() {
                let taken = host.take(to_host.remove(0)).unwrap();
                for message in taken.reply {
                    guest.take(message).unwrap();
                }
                to_host.extend(guest.read_files(&NONE).unwrap());
            }
            let state = |copy: &mut SharedProject| -> Vec<(String, String)> {
                copy.write_files(&NONE).unwrap();
                assert_eq!(copy.read_files(&NONE).unwrap(), []);
                copy.save(clean).unwrap();
                let files = copy.files_on_disk().into_iter();
                let read = |it: PathBuf| String::from_utf8_lossy(&fs::read(it).unwrap()).into();
                let mut state: Vec<_> = files.map(|(name, place)| (name, read(place))).collect();
                let folders = copy.folders_on_disk().into_iter();
                state.extend(folders.map(|(name, _)| (format!("{name}/"), String::new())));
                state
            };
            let (ours, theirs) = (state(&mut host), state(&mut guest));
            assert_eq!(ours, theirs);
            ours
        }
    }

    #[test]
    fn folders_made_and_deleted_apart_are_merged() {
        let pair = Pair::new();
        let make = |who: usize, name: &str| fs::create_dir_all(pair.file(who, name)).unwrap();
        let delete = |who: usize, name: &str| fs::remove_dir(pair.file(who, name)).unwrap();
        fs::write(pair.file(0, "main.tex"), "main").unwrap();
        for name in ["host", "guest", "both", "kept"] {
            make(0, name);
        }
        assert_eq!(pair.meet(true).len(), 5);
        delete(0, "host");
        delete(1, "guest");
        delete(0, "both");
        delete(1, "both");
        make(0, "new by host");
        make(1, "new by guest");
        let expected = [
            ("main.tex", "main"),
            ("kept/", ""),
            ("new by guest/", ""),
            ("new by host/", ""),
        ];
        assert_eq!(pair.meet(true), files(&expected));
        assert_eq!(pair.meet(false), files(&expected));
    }

    #[test]
    fn changes_made_apart_are_merged() {
        let pair = Pair::new();
        let write = |who: usize, name: &str, text: &str| {
            fs::write(pair.file(who, name), text).unwrap();
        };
        let rename = |who: usize, old: &str, new: &str| {
            fs::rename(pair.file(who, old), pair.file(who, new)).unwrap();
        };
        let delete = |who: usize, name: &str| fs::remove_file(pair.file(who, name)).unwrap();
        for name in ["both", "host", "guest", "edited", "moved", "met"] {
            write(0, name, &format!("{name} one two"));
        }
        write(0, "x.png", "\0old");
        write(0, "y.png", "\0same");
        assert_eq!(pair.meet(true).len(), 8);

        write(0, "both", "zero both one two");
        write(1, "both", "both one two three");
        delete(0, "host");
        delete(1, "guest");
        // Deleted here, but with new work there.
        delete(0, "edited");
        write(1, "edited", "edited one two three");
        rename(1, "moved", "renamed");
        write(0, "moved", "moved one two more");
        rename(0, "met", "met by host");
        rename(1, "met", "met by guest");
        write(0, "new", "by host");
        write(1, "new", "by guest");
        write(0, "x.png", "\0host");
        write(1, "x.png", "\0guest");
        write(1, "y.png", "\0changed");
        let expected = [
            ("both", "zero both one two three"),
            ("edited", "edited one two three"),
            ("met by host", "met one two"),
            ("new", "by host"),
            ("new 2", "by guest"),
            ("renamed", "moved one two more"),
            ("x 2.png", "\0guest"),
            ("x.png", "\0host"),
            ("y.png", "\0changed"),
        ];
        assert_eq!(pair.meet(true), files(&expected));
        assert_eq!(pair.meet(true), files(&expected));
    }

    #[test]
    fn after_a_crash_both_versions_stay() {
        let pair = Pair::new();
        fs::write(pair.file(0, "a.tex"), "a").unwrap();
        pair.meet(false);
        fs::write(pair.file(1, "a.tex"), "a typed").unwrap();
        let expected = [("a 2.tex", "a typed"), ("a.tex", "a")];
        assert_eq!(pair.meet(true), files(&expected));
    }

    #[test]
    fn an_interrupted_return_does_no_harm() {
        let pair = Pair::new();
        for name in ["a.tex", "b.tex"] {
            fs::write(pair.file(0, name), "one two").unwrap();
        }
        pair.meet(true);
        fs::write(pair.file(1, "a.tex"), "one two three").unwrap();
        fs::write(pair.file(0, "a.tex"), "zero one two").unwrap();
        fs::write(pair.file(0, "new.tex"), "new").unwrap();
        fs::rename(pair.file(0, "b.tex"), pair.file(0, "c.tex")).unwrap();
        {
            let [ours, theirs] = [0, 1].map(|it| Some(pair.stores[it].path()));
            let host = SharedProject::share(pair.folders[0].path(), &[], ours).unwrap();
            let mut guest = SharedProject::join(host.id(), theirs, || unreachable!()).unwrap();
            assert!(guest.is_old());
            for message in host.text_messages().unwrap() {
                guest.take(message).unwrap();
            }
            guest.save(true).unwrap();
        }
        let expected = [
            ("a.tex", "zero one two three"),
            ("c.tex", "one two"),
            ("new.tex", "new"),
        ];
        assert_eq!(pair.meet(true), files(&expected));
    }

    #[test]
    fn a_viewer_goes_on_with_the_same_copy() {
        let pair = Pair::new();
        for (name, text) in [
            ("a.tex", "one"),
            ("b.tex", "two"),
            ("c.tex", "three"),
            ("x.png", "\0x"),
            ("y.png", "\0y"),
        ] {
            fs::write(pair.file(0, name), text).unwrap();
        }
        let meet = || {
            let [ours, theirs] = [0, 1].map(|it| Some(pair.stores[it].path()));
            let mut host = SharedProject::share(pair.folders[0].path(), &[], ours).unwrap();
            let folder = || Ok(pair.folders[1].path().to_path_buf());
            let mut viewer = SharedProject::join_to_view(host.id(), theirs, folder).unwrap();
            viewer.discard = |path| fs::remove_file(path);
            for message in host.text_messages().unwrap() {
                viewer.take(message).unwrap();
            }
            for id in host.binaries() {
                let content = fs::read(host.location(id).unwrap()).unwrap();
                let message = host.binary_message(id, content).unwrap();
                viewer.take(message).unwrap();
            }
            assert!(viewer.arrived().unwrap().is_empty());
            viewer.save(true).unwrap();
            host.save(true).unwrap();
            viewer.is_old()
        };
        assert!(!meet());
        fs::write(pair.file(0, "a.tex"), "one more").unwrap();
        fs::remove_file(pair.file(0, "c.tex")).unwrap();
        fs::write(pair.file(1, "a.tex"), "mine").unwrap();
        fs::write(pair.file(1, "x.png"), "\0mine").unwrap();
        fs::remove_file(pair.file(1, "b.tex")).unwrap();
        fs::remove_file(pair.file(1, "y.png")).unwrap();
        assert!(meet());
        let read = |name| fs::read_to_string(pair.file(1, name)).ok();
        assert_eq!(read("a.tex").as_deref(), Some("one more"));
        assert_eq!(read("b.tex").as_deref(), Some("two"));
        assert_eq!(read("c.tex"), None);
        assert_eq!(read("x.png").as_deref(), Some("\0x"));
        assert_eq!(read("y.png").as_deref(), Some("\0y"));
        let mut texts: Vec<_> = fs::read_dir(pair.folders[1].path())
            .unwrap()
            .filter_map(|it| fs::read_to_string(it.unwrap().path()).ok())
            .collect();
        texts.retain(|it| it.contains("mine"));
        assert_eq!(texts.len(), 2);
    }

    #[test]
    fn a_copy_is_in_one_session_at_a_time() {
        let pair = Pair::new();
        let store = Some(pair.stores[0].path());
        let host = SharedProject::share(pair.folders[0].path(), &[], store).unwrap();
        assert!(SharedProject::share(pair.folders[0].path(), &[], store).is_err());
        // Someone joins their own session, with the same memory.
        let new_folder = || Ok(pair.folders[1].path().to_path_buf());
        let guest = SharedProject::join(host.id(), store, new_folder).unwrap();
        assert_eq!(guest.root(), pair.folders[1].path());
        assert!(!guest.is_old());
    }

    #[test]
    fn random_changes_made_apart_end_the_same() {
        const NAMES: [&str; 5] = ["a.tex", "b.tex", "c.tex", "x.png", "y.png"];
        for seed in 1..=150u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut random = |below: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 20) as usize % below
            };
            let pair = Pair::new();
            for step in 0..40 {
                let who = random(2);
                let (name, other) = (NAMES[random(5)], NAMES[random(5)]);
                let (file, target) = (pair.file(who, name), pair.file(who, other));
                match random(8) {
                    0..=2 => {
                        let old = fs::read_to_string(&file).unwrap_or_default();
                        let start = if name.ends_with("png") { "\0" } else { "" };
                        fs::write(file, format!("{start}{step}{old}")).unwrap();
                    }
                    3 if file.exists() && !target.exists() => fs::rename(file, target).unwrap(),
                    4 if file.exists() => fs::remove_file(file).unwrap(),
                    5 => drop(pair.meet(random(4) > 0)),
                    _ => {}
                }
            }
            pair.meet(true);
        }
    }

    /// Windows counts file times in steps, so a quick second change of the
    /// same size can keep the time of the first.
    #[test]
    fn quick_changes_of_the_same_size_are_seen() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("x.png");
        fs::write(&place, "\0aa").unwrap();
        let mut copy = copy(folder.path(), true);
        assert_eq!(copy.read_files(&NONE).unwrap(), []);
        let time = fs::metadata(&place).unwrap().modified().unwrap();
        fs::write(&place, "\0bb").unwrap();
        fs::File::options()
            .write(true)
            .open(&place)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let news = copy.read_files(&NONE).unwrap();
        assert!(matches!(&news[..], [Message::Binary { content, .. }] if content == b"\0bb"));
    }

    #[test]
    fn hostile_names_change_nothing() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.tex"), "a").unwrap();
        let outside = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), folder.path().join("out")).unwrap();
        let mut host = copy(folder.path(), true);
        let id = host.id_of(&folder.path().join("a.tex")).unwrap();
        for path in ["../evil", ".git/hooks/x", "out/evil"] {
            if path.starts_with("out") && cfg!(not(unix)) {
                continue;
            }
            let path = path.to_string();
            let new = Message::Binary {
                id: 1,
                path: path.clone(),
                base: None,
                content: Vec::new(),
            };
            assert!(host.take(new).is_err());
            assert!(host.take(Message::Moved { id, path }).is_err());
        }
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        assert_eq!(host.files.len(), 1);
    }

    #[test]
    fn a_file_that_cannot_be_deleted_does_not_return() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.tex");
        fs::write(&file, "a").unwrap();
        let mut host = copy(folder.path(), true);
        host.discard = |_| Err(io::ErrorKind::PermissionDenied.into());
        let id = host.id_of(&file).unwrap();
        assert!(host.take(Message::Removed { id }).is_err());
        assert_eq!(host.read_files(&NONE).unwrap(), []);
        assert!(file.exists());
    }

    #[test]
    fn line_endings_and_open_files_are_respected() {
        let (ours, theirs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = ours.path().join("main.tex");
        fs::write(&file, "one\r\ntwo\r\n").unwrap();
        let mut host = copy(ours.path(), true);
        let mut guest = copy(theirs.path(), false);
        for message in host.text_messages().unwrap() {
            guest.take(message).unwrap();
        }
        fs::write(theirs.path().join("main.tex"), "one\ntwo\nthree\n").unwrap();
        let news = guest.read_files(&NONE).unwrap();
        let [update @ Message::Update { id, .. }] = news.as_slice() else {
            panic!("{news:?}");
        };
        assert_eq!(host.take(update.clone()).unwrap().relay.len(), 1);
        assert_eq!(host.take(update.clone()).unwrap(), Taken::default());
        host.write_files(&BTreeSet::from([*id])).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"one\r\ntwo\r\n");
        host.write_files(&NONE).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"one\r\ntwo\r\nthree\r\n");
        assert_eq!(host.read_files(&NONE).unwrap(), []);
    }
}
