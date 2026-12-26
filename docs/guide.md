# Ream user guide

Ream is an editor for LaTeX and Typst. It shows the document beside its text, builds LaTeX without a TeX installation of its own, talks with AI agents, and lets people work on a project together, straight between their computers. This guide is for people who use it; [building Ream](building.md) is for people who work on it. For things that take some setting up, such as LaTeX, working together through Dropbox, your own server or an AI agent, see the [how-to guides](how-to/README.md).

- [Installing](#installing)
- [First steps](#first-steps)
- [Using Ream](#using-ream)
- [When something does not work](#when-something-does-not-work)

## Installing

### Linux

Each release has these packages, for x86-64 and for ARM (aarch64), which run on RHEL 9, Ubuntu 22.04, Debian 12 and anything newer:

| File | For | Install with |
| --- | --- | --- |
| `ream-….rpm` | Fedora, RHEL, Rocky, Alma | `sudo dnf install ./ream-*.rpm` |
| `ream_….deb` | Ubuntu, Debian, Mint, Pop!_OS | `sudo apt install ./ream_*.deb` |
| `Ream-….AppImage` | any other | `chmod +x Ream-*.AppImage`, then start it |
| `ream-…-linux-….tar.gz` | without administrator rights | `tar -xzf ream-*.tar.gz -C ~/.local` |

The server, `ream-node`, is a package of its own as `.rpm` and `.deb`, and comes with the tarball. For Arch Linux, the release has a `PKGBUILD`: put it in an empty folder and run `makepkg -si` there; it downloads the tarball of the same release. Ream is not on the AUR yet. The scripts in `packaging/linux` make each kind from programs that are already built, so that they can also be made by hand; build the programs on RHEL 9 or a copy of it, such as AlmaLinux 9, for them to run everywhere.

### macOS and Windows

On macOS, open `Ream-….dmg` and drag Ream to Applications. It is not signed with a paid certificate, so macOS refuses to open it the first time. Try once, then open System Settings, choose "Privacy & Security", scroll down to "Security" and click "Open Anyway". `.tex`, `.typ` and folders can then be opened with Ream from the Finder.

On Windows, run `Ream-…-windows-x86_64-setup.exe`, or on a computer with an ARM processor, such as a Surface Pro X or a Copilot+ PC, `Ream-…-windows-aarch64-setup.exe`. It installs for your account without administrator rights, unless you choose all users, and can make Ream the program that opens `.typ` files and offer it for `.tex` files. Windows warns about an unknown publisher first: choose "More info", then "Run anyway".

### Updates

Ream asks GitHub at each start whether a newer version is out and says so in the status bar; "Updates" in the settings turns that off.

Installed from the AppImage, the tarball, the disk image on macOS or the installer on Windows, Ream can update itself: click "Update and Restart" beside the notice. It downloads the new version, checks that it was signed with Ream's key, and puts it in place; "Restart Now" then closes Ream, asking about unsaved changes, and starts the new version. On Windows the installer of the new version runs without questions after Ream has closed, and starts it. A file whose signature does not match is refused with "Not updated" and the reason, and nothing changes. The AppImage and the tarball must be in a folder you can write to, such as your home folder; a tarball in `/usr/local` is updated by hand. Versions before 0.10.0, and on Windows before 0.10.1, cannot update themselves: install a newer one by hand. In 0.10.0 and 0.10.1 "Restart Now" does nothing: close Ream yourself, and the new version starts.

The `.rpm`, the `.deb` and the `PKGBUILD` are updated by downloading the new version from the [releases](https://github.com/t1sk3/ream/releases) and installing it as before.

There is no package repository for Ream, so the system's package manager does not hear of new versions; Ream's own notice is what tells you, also for the `.rpm` and the `.deb`. Before 0.8.1, Ream from these packages did not ask GitHub at all.

## First steps

Never used Typst or LaTeX? [Your first document](how-to/first-document.md) takes you from an empty page to a PDF in about ten minutes.

Ream starts with its logo, a button for a new document and the projects you opened last. A project is a folder: open one with *File → Open Folder…*, or a single file with *File → Open File…*. *File → Open Recent* lists the folders you opened before; *Clear Recent* empties the list. Opening another folder closes the files of the one that was open, after asking whether to save changes; files from outside it stay open. A new document saved while no folder is open makes its folder the project. Ream keeps the list of files on the left, the text in the middle and the document on the right.

*File → New* opens a new Typst document; the first one on the start page shows what Ream can do. To start in LaTeX instead, choose *New documents: LaTeX* in the settings, or use *Or in LaTeX* on the start page or *File → New LaTeX Document*: it opens a short LaTeX document with a title and a first section. New documents in both languages are on A4 paper with margins of 2 cm, narrower than either language would choose by itself, so that there is more room for text; the line at the top of the document sets them, and you can change it. *File → New from Template…* makes a project in a new folder: a paper, a thesis, a letter or slides, in LaTeX or Typst. Typst documents follow your typing. LaTeX documents are built when you save, with Ctrl+S, and the build includes what you changed in other open files without saving them; a new one that has not been saved yet is built whenever you stop typing for a moment. With several files, Ream finds the main file by itself (see [Using Ream](#using-ream) if it picks the wrong one).

When another program changes a file of the project, such as another editor, a script that draws a figure, or Stata writing a table or a PDF graph, Ream builds again by itself, and open files show the change unless you have edited them here too.

To build LaTeX, Ream uses the LaTeX installed on your computer, or else offers to download Tectonic, which fetches the packages a document needs while building. Under *Tools → Programs…* you can also download the language servers that give better completion.

Settings are under *File → Settings…*, or Ctrl+, (*Ream → Settings…* on macOS). *View → All Commands…* lists every command with its keys, and you can give commands keys of your own.

## Using Ream

| Input (Command instead of Ctrl on macOS) | Action |
| --- | --- |
| Ctrl+O, Ctrl+Shift+O | Open a file, open a folder |
| Ctrl+S | Save; also builds LaTeX |
| Ctrl+Shift+J | Show the text at the caret in the preview |
| Ctrl+click in the text | Show that place in the preview, or open the file that the line includes |
| Double-click in the preview | Go to the source, or follow a link |
| Ctrl+Space | Show completions |
| Tab, Shift+Tab | Take a suggestion, then go to the next or previous place to fill in |
| Ctrl+/ | Make the selected lines comments, or text again |
| Ctrl+B, Ctrl+I, Ctrl+U | Bold, italic, underline |
| Ctrl+Shift+M | Formula |
| Ctrl+D | Select the word, then its next occurrence as well |
| Ctrl+L, Ctrl+Shift+K | Select the line, delete it |
| Ctrl+Enter | Start a line below |
| Alt+Up, Alt+Down | Move the line |
| Ctrl+Shift+Alt+Up, Ctrl+Shift+Alt+Down | Duplicate the line (Shift+Alt on macOS and Windows) |
| Ctrl+], Ctrl+[ | Indent, outdent |
| Ctrl+G, Ctrl+Shift+G | Go to a line (Ctrl+G on macOS too), go to a heading |
| F2 | Rename the label or source at the caret in the whole project |
| F7 | Go to the next mistake in spelling or grammar |
| Shift+Alt+F | Format the document |
| Ctrl+Shift+C, Ctrl+Shift+R | Insert a citation, insert a reference |
| Ctrl+Shift+P | Search in all commands |
| Ctrl+, | Settings: themes, sizes, spelling and your own shortcuts |
| Ctrl+Shift+N | Start a project from a template |
| Ctrl+Shift+Y | Insert a symbol or a part of a formula |
| Ctrl+Shift+E, Ctrl+Shift+T | Insert an equation, insert a table |
| F8, Shift+F8 | Go to the next or previous problem |
| F6, Shift+F6 | Next or previous part of the window, such as from the text to the preview. Tab goes on from there |
| Ctrl+Tab, Ctrl+Shift+Tab | Next or previous tab |
| Ctrl+E | Export the preview as PDF |
| Ctrl+P | Print the document |
| Ctrl+Alt+G | Show what changed, and commit it with Git |
| Ctrl+Alt+M | Comment on the selected text |
| Ctrl+N | New file |
| Ctrl+Shift+S | Save as |
| Ctrl+Shift+B | Build now, also when nothing changed |
| Ctrl+F, Ctrl+H | Find, replace |
| Ctrl+W, Ctrl+Q | Close the tab, quit |
| Ctrl+Shift+A | Show or hide the AI chat |
| Ctrl+plus, Ctrl+minus | Zoom the preview; Ctrl+wheel and pinching work too |
| Ctrl+0 | Fit the preview to its pane |
| Ctrl+Shift+D | Switch between light and dark mode |

"New from Template…" in the File menu starts a paper, thesis, presentation or letter in LaTeX or Typst, or any template from Typst Universe, in a folder of its own.

"Versions with Git" in the View menu shows what changed since the last commit, also in documents that are not saved yet, and commits, pushes and pulls. It uses the Git that is installed, with your keys and settings. "History" lists the latest commits: "Uncommit" takes away the newest one while it is not pushed, and keeps its changes in the files; "Revert" makes a new commit that takes an older or pushed one back. The branch button lists the branches, switches to one, and starts a new one from where you are. The File menu also exports the pages as PNG or SVG, and prints the document: choose the printer, the number of copies, which pages and whether to use both sides of the paper. On Linux and macOS this goes through CUPS, which both have; printers are set up in the settings of the system. On Windows, the document goes to the program that prints PDF files there, or opens in your PDF reader to print it from there.

The menu bar holds all commands. Settings are in its View and File menus, such as following the system theme and saving automatically. Spelling is checked in the language that the document states, with `#set text(lang: "nl")` in Typst or babel and polyglossia in LaTeX. Ream offers to download the dictionary; "Spelling and Grammar…" in the Tools menu has all languages and sets the one for documents that state none. Parts in another language are checked in that one, if its dictionary is there: `\foreignlanguage{german}{…}`, `\begin{otherlanguage}{german}`, `\selectlanguage` and polyglossia's `\textgerman{…}` in LaTeX, and `#text(lang: "de")[…]` or a later `#set text(lang: "de")` in Typst. Right-click a marked word for suggestions. In English, the grammar is checked too, on your own computer; point at a green line to read what may be wrong. For other languages, Ream can use [LanguageTool](https://languagetool.org/dev): start its server on your computer, or its Docker image, and choose "Find it on this computer" in "Spelling and Grammar…". You can also give the address of another LanguageTool server; your text then goes there, so choose only one you trust. Ream never sends your text anywhere without that. The status bar counts the words, without formulas, code and comments.

"Vim keys" in the settings, under Writing, edits the text as in Vim. Normal mode takes Ctrl+D, U, F, B and R for itself; in insert mode all shortcuts work as usual. `"+y` and `"+p` use the clipboard. Macros, marks and block selection are missing.

Everything works without a mouse: F6 goes around the parts of the window, Tab to the next thing in it, and Enter or Space presses it. Screen readers get names for all of it, but none has been tried with Ream yet.

"Citation from Zotero…" in the Insert menu needs a running Zotero with "Allow other applications on this computer to communicate with Zotero" turned on, in its settings under Advanced. The source is copied into the project's bibliography, so others do not need Zotero.

"Import Sources from BibTeX…" in the Insert menu copies the entries of one or more `.bib` files into the project's bibliography, and says how many were there already.

"New Source…" in the Insert menu adds a source that is not in the bibliography yet. Paste a DOI, an ISBN or an arXiv number, or a link to one, and press Enter or "Fill in": Ream asks doi.org, Open Library or arXiv, and fills in the form. Only that number goes out. Or choose the kind of source, an article, a book, a chapter, a conference paper, a thesis, a report, a web page or a preprint, and fill in its form by hand: each kind asks for what it needs. Authors are written "Last, First", separated by semicolons. The key is made from the first author, the year and the first word of the title, such as `lecun2015deep`, unless you type one. Below, the entry is shown as it will be written. "Add and cite" (Ctrl+Enter) adds it to the bibliography and cites it at the caret, and "Add" only adds it. It goes into the BibTeX file that the document names, or into a new `references.bib`; for a Typst document whose bibliography is a YAML file, it is written in that format, which Typst reads too. If the project has the source already, with the same DOI, or the same title, year and authors, Ream says so and cites that one instead of adding it twice.

The outline below the files shows the headings of the whole document. In LaTeX, commands that the document defines itself count too: after `\newcommand{\mysection}[1]{\section{#1}\label{sec:#1}}`, `\mysection{Results}` is a heading with the label `sec:Results`, and after `\newcommand{\secref}[1]{Section~\ref{sec:#1}}`, `\secref{` suggests the labels that start with `sec:`. Renaming such a label (F2) changes these places as well.

Parts of a document, such as chapters, show the preview of the main file that includes them, with `\include` or `\input` in LaTeX and `#include` in Typst. If Ream picks the wrong one, right-click the main file in the file tree and choose "Main file"; `% !TEX root = ../thesis.tex` at the top of a LaTeX part works too. Ctrl+click (⌘+click on macOS) on an `\include`, `\input` or `#include` line opens that file; the mouse pointer becomes a hand over such a line while you hold Ctrl. Anywhere else in the text, it shows that place in the preview, in LaTeX as it was last built. A table, diagram or other file that Ream made opens in its window.

The buttons above the file tree create files and folders; right-click an entry to rename it or move it to the trash. Drag a file or folder onto another folder, or onto a file in it, to move it there; onto the empty space below the list, it moves to the top of the project. Open documents go along. The tree follows what other programs do in the folder as it happens, such as the PDF that a build makes, and the Git panel follows commits and branches made in a terminal.

Settings are in `ream/settings.json` in your configuration folder (`~/.config` on Linux).

Ream completes common commands, and the labels, sources and files of your project, by itself. Better completion and help on hover come from [tinymist](https://github.com/Myriad-Dreamin/tinymist) (Typst) and [texlab](https://github.com/latex-lsp/texlab) (LaTeX). Download them under "Programs…" in the Tools menu, along with [Tectonic](https://tectonic-typesetting.github.io), which builds LaTeX if you have no LaTeX installed, and the Biber that Tectonic needs for `biblatex` (not for Linux on ARM; on Windows on ARM, Tectonic and Biber are the programs for x86-64, which Windows runs through its emulation; Fedora, RHEL and Arch Linux also need their package `libxcrypt-compat`). Node and uv are there too, for AI agents that need them. Ream also finds them on your `PATH`.

"Look for updates" there finds newer versions. "Versions for This Project…" in the Tools menu binds a project to certain versions of Typst, Tectonic and the two helpers. They are kept in `ream.toml` in the project's folder, so that everyone who works on it gets the same result:

```toml
[versions]
typst = "0.14.2"
```

Ream offers to download what is missing. Another Typst than the built-in one updates the preview when you save instead of while you type, and cannot jump between text and page.

The same place offers the complete [TeX Live](https://tug.org/texlive/) in three sizes, from 250 MB to 1.8 GB to download. It stays in Ream's own folder, needs no administrator rights, and can be extended or removed there. Once installed, Ream uses it instead of other LaTeX installations, and an error about a missing package gets a button that installs the package. On Linux it needs Perl.

Typst packages are downloaded when a document imports them, into the same folder that the `typst` command uses.

### Working together

Open a folder and choose "Work Together…" in the Tools menu, or the button with two people. Sharing creates an invite to send to people you trust: everyone you let in can read and change every file of the project. They paste it in the same place, and you decide who comes in. If an invite reached someone it should not have, "New invite" replaces it: the old one stops working, and those already in stay. Everyone then types in the same files and sees where the others are.

The status bar has a coloured circle with an initial for each of the others, in the colour of their caret. Hold the mouse on it to see which file they are in, and click it to go to their place. With more than eight others, the rest are counted; "Work Together…" lists everyone.

When someone asks to join, you can also let them in only to view. They see everything and can chat, but change nothing; you can change this during the session. "Follow" takes you wherever someone goes, until you type, click or scroll in the text yourself. "Chat" in the status bar is for writing to everyone in the session; it is not saved. Everyone in a session needs the same version of Ream; if the versions differ, both are told which version is needed.

Others can change a shared project, so its LaTeX documents cannot run programs, use the project's `latexmkrc` or build with LuaLaTeX or Tectonic, which can write any of your files; an installed LaTeX, such as TeX Live, still builds them, unless the project asks for a version of Tectonic. A project stays shared after the session, also without a connection, and so do projects on a server or in a shared folder. To allow one of these for a project whose people you trust, use *Settings → Running programs*; they are off again the next time, unless you choose "Keep for this project". Projects that you downloaded count as your own, where LuaLaTeX and Tectonic are allowed unless you turn them off there. On Linux and macOS, LaTeX builds also run in a sandbox of the system, which keeps them from writing outside the project and TeX's own folders, and in shared projects from reading your home folder; where it is strong enough, LuaLaTeX and Tectonic build shared projects without being allowed. *Settings → Running programs* says whether your computer has it; see [security](security.md).

Select some text, right-click it and choose *Comment…* to comment on it, also without a session. The comment appears when the mouse is on the text, and the Comments panel lists all of them. Comments are kept in the project, in `.ream/comments.json`. In a session everyone sees them at once, and people who only view can comment as well. On your own server and through a shared folder they travel with the changes.

There is no server: guests connect to your computer, directly or through a public relay that cannot read along. If you run an [iroh relay](https://docs.iroh.computer/concepts/relays) yourself, choose *Use your own relay…* before sharing; the invite then tells your guests to use it as well. People you work with often can become *friends*: once you have added each other during a session, you can ask to join while the other one shares, without an invite. For this, Ream keeps a secret key on your computer. While you share, anyone who knows your public key, such as people you have worked with, can look up how to reach you; they still need your approval. The session lasts until you stop sharing, and guests keep their copy of the project. Everyone can go on alone; share the folder again, and those who join with the new invite have their changes merged into their old copy and yours. The invite contains your network address, so do not post it in public. While a session runs, files are saved automatically.

### Your own server

A server keeps a shared project available when nobody else is online. Any computer that is always on will do, such as a Raspberry Pi, a NAS or a small rented server. Run `ream-node` on it: the first time, it prints a code. Keep the code to yourself, as whoever has it can use the server.

In Ream, choose *Use your own server…* under "Work Together…", paste the code, and then *Keep “…” on your server*. The server copies the project, and from then on it is the host. You get two invites, to edit and to view, which work at any time. People who have one come in without waiting for you, and are recognized next time without one. Opening the folder joins the project on the server again; if the server cannot be reached, you can go on, and Ream tries again later and merges what you changed. Removing someone makes the old invites useless, and you can give out new ones. *Take it off the server* deletes the server's copy; everyone keeps theirs.

Kept this way, the server can read the projects on it. *Keep it sealed* is for servers you do not want to trust: the server then keeps only encrypted changes that it cannot read, and only people with the invite can. What you save reaches the others within a few seconds, but you do not see each other type. *Change the key…* shuts out whoever does not get the new invite; they keep what they had.

`packaging/node` has a container file and a systemd service. With a container:

```sh
podman build -f packaging/node/Containerfile -t ream-node .
podman run -d --name ream-node --network host -v ream-node:/data ream-node
podman exec ream-node ream-node code
```

`ream-node --help` lists its options: `--data` for the folder that it keeps everything in, `--relay` for your own relay and `--local` for the same network only.

### Without being online together

*Share through a folder…* shares a project through a folder that a sync program such as Nextcloud, Syncthing or Dropbox keeps the same on everyone's computer. Everything in it is encrypted, so the sync service cannot read it. Send the invite to the others; they paste it under "Work Together…" and choose their own copy of that folder. What you save reaches them when the folder is synced, and theirs reaches you, without anyone needing to be online at the same time. Tick *Connect to others who have it open* in the same place to have what you save reach the others within seconds while you both have the project open, without waiting for the sync program. It is off by default, and each person chooses it for their copy. [Working through synced folders](how-to/shared-folders.md) shows how, step by step, for Dropbox, Google Drive, OneDrive, iCloud, Nextcloud and Syncthing.

### History

*File → History…* keeps versions of the whole project under a name of your choosing, such as "Sent to my supervisor". Compare one with the project as it is now, see what changed in a file, bring back one file, or go back to the version entirely; how the project was just before is kept too. Ream also keeps a version by itself when you open a project that has changed for more than a day, and lets older automatic ones go after 30. Versions are kept inside the project, in `.ream/history`, so they move with it. This works without Git.

*File → Export Backup…* writes the whole project, with its comments, into one zip file.

### Typst packages and fonts

"Typst Packages…" in the Tools menu searches [Typst Universe](https://typst.app/universe) and imports a package into the open document. The list is kept for a day, and packages that were used once also work without the internet. "On this computer" lists the packages that were downloaded, with the room each takes, and removes those you no longer need; Typst downloads one again when a document imports it.

"Fonts…" lists the fonts that Typst documents can use. Font files in a folder named `fonts` in your project are used without installing them, also by the people you work with. This also works in LaTeX documents built with XeLaTeX or LuaLaTeX, where `\setmainfont{MyFont.otf}` works on every system. By their name, XeLaTeX finds them only on Linux.

If a document asks for a font that you do not have, the message has a button that downloads it from [Google Fonts](https://fonts.google.com) into that folder; nothing is installed on your system. For Times New Roman, Arial, Courier New, Calibri, Cambria and Georgia, which are not free, it offers a free font whose letters are as wide, and changes the name in the document. Google sees the name of the font and your network address, but only when you click.

### AI chat

Open a folder, then the robot button at the top right. "Get agents…" there, or "AI Agents…" in the Tools menu, installs agents such as Claude, Devin and Codex from the [public registry](https://agentclientprotocol.com) of the protocol. Some need Node, a few Python; Ream downloads its own Node or uv, which installs those in Python, if you have none, and keeps its Node up with Node's security releases. Agents on your `PATH` are listed as well. Each agent uses its own login. Add others in the settings file:

```json
"agents": [{ "name": "My agent", "program": "/path/to/agent", "arguments": ["--acp"] }]
```

An agent is a program that runs with your rights. Changes it makes through Ream are shown as a diff first; an agent that uses its own tools decides itself when to ask.

Above the input, a chip names the file you have open and the line of the caret, or the lines you selected. Each message tells the agent about it, with the selected text, so "explain this" or "fix this paragraph" needs no file name. The × on the chip leaves the file out until you open another one. Drag files onto the chat, from the file list or from outside Ream, to send them along with the next message too, or paste them, or a screenshot, into the input. Or type `@` and a few letters of a file name in the input: choose a project file from the list with the arrow keys and Enter, or click it, and it goes along the same way. Escape closes the list and keeps the `@` as you typed it. Pictures (PNG, JPEG, GIF, WebP, up to 5 MB) are shown to agents that can look at them; other agents get the file to read.

Tick "Accept edits" below the input to let agents change ordinary project files without asking. Ream remembers this per project. Commands, hidden files such as those in `.git`, and files outside of the project still ask. Each such edit gets a note in the chat with "Undo", which takes it back also when the file is not open, unless the file changed since.

The plus button above the chat starts another conversation beside the current one, and the robot button one with a different agent. They can work at the same time. The clock button lists earlier conversations about the project, if the agent keeps them.

Ream also offers agents tools of its own: one builds the open document and returns its errors, one shows a finished page as a picture, one reads the text of the finished PDF page by page, one gives them a copy of the PDF to open with their own tools, and one reads the logs of the build.

### Tables

*Insert → Table…* opens a grid to type in. Paste cells copied from a spreadsheet into a cell to fill the table from there, or import a CSV file or a sheet of Excel or LibreOffice. The buttons for the rows and columns, for the header and the file, and "More options" at the bottom each stay together. The buttons above the columns, in the row "Align", set their alignment: left, centred or right, and in "More options" also lined up at the decimal point. The caption and label go below. The preview shows the table as it will look. As in a spreadsheet, Enter and the arrow keys go down and up a column (Shift+Enter goes up), and Tab goes to the next cell; past the last row, a new one comes. "Add row" and "Add column" put the new one below or beside the cell with the caret, and "Remove row" and "Remove column" remove the caret's own.

An imported CSV file stays linked: the cells come from it, and the table follows when the file changes, also when another program changes it. In Typst the table reads the file itself, so it follows even without Ream. Cells may be separated by commas, semicolons or tabs, as spreadsheets with a decimal comma write them; [Stata and Excel](how-to/stata-and-excel.md) shows how files from those programs stay up to date. A sheet of an `.xlsx`, `.xls` or `.ods` file is imported through a CSV file that Ream writes in `data` and writes again when the spreadsheet is saved; choose the sheet, the cells and the decimal sign above the grid. Only values are taken over, and Ream never changes the spreadsheet. Click "Linked to …" to type the cells in Ream instead. "More options" shows the rest, and the code beside the preview; tables that use any of it open with it shown. The row of buttons for the cell with the caret merges it with the cell to its right or below, splits it again, and gives it a colour. A column can line numbers up at their decimal point, and can have a width in centimetres, in which its text wraps. Lines go above and below the table and under the header, around every cell, or nowhere. Notes, such as where the numbers come from, go under the table. "Over several pages" lets a long table go on over the next page, with the header repeated. Typst cannot line numbers up at their point, and says so; they go on the right there.

"Insert" writes the table to a file of its own, such as `created/tables/results.tex`, and puts the line that includes it at the caret. The code is ordinary LaTeX or Typst, so the file also works without Ream. In LaTeX, the table uses packages such as booktabs; if the main file does not load them yet, Ream adds them to its preamble and says so in the status bar. Such lines end in `% added by Ream`, and Ctrl+Z takes them back. In Typst, created files import the packages they need themselves.

A new document that is not saved yet takes tables, diagrams, plots and figures too. Until it is saved, their code goes into the document itself, between two lines that start with `ream:`, so the preview shows them at once and they open again as usual. When you save the document, Ream moves each to a file of its own under `created/` and puts the line that includes it in its place. When you move a created file to the trash, Ream offers to remove such lines that no other created file needs; lines that you wrote stay.

To change a table later, right-click the line that includes it, or its file in the file list, and choose "Edit table…", or click the button with that name that the status bar shows while the caret is on the line. A created file says in its first line what made it, so it opens again also after you move or rename it. If someone changed the table's code by hand since, Ream says so and replaces those changes only if you save again.

### Diagrams

*Insert → Diagram…* opens a canvas with a flowchart to start from. "Start from" offers others: a tree, a mind map and a state machine. Double-click an empty spot to add a shape, and type its text in the field below the canvas. Shapes snap to a grid when you drag them. The canvas has no edges: drag its empty space, or scroll, to move around, and "Show all" brings everything back into the middle, as it is when the window opens. "Add shape" at the top puts a new shape below the others; if a shape is selected, the new one gets an arrow from it, so a flowchart grows by adding one step after another. A shape made by double-clicking stands on its own. To draw an arrow yourself, select a shape, click "Arrow to…", and then the shape it goes to. Click an arrow to give it a text, arrowheads at either end, a bend, or the other direction. The buttons at the top choose the shape: a box, a rounded box, a circle, an ellipse, a diamond, or text without a border. The colours colour the selected shape. Below, the diagram is shown as the compiler draws it.

The canvas also works with keys, once you click it: Tab and Shift+Tab select one shape after another, the arrow keys move the selected one by half a step, Delete or Backspace removes it or the selected arrow, Ctrl+D (Cmd+D on macOS) duplicates it, and Enter edits its text; Escape goes back to the canvas from there. Escape on the canvas stops drawing an arrow or lets go of the selection, and closes the window only when nothing is selected. Ctrl+Z (Cmd+Z) undoes a change and Ctrl+Shift+Z or Ctrl+Y redoes it; so do the "Undo" and "Redo" buttons.

"How it works" at the bottom of each creator lists its keys and what you can click. In every creator, Ctrl+Enter (Cmd+Enter on macOS) inserts or saves, also while you type in one of its fields. In the plot creator, Enter in a formula goes to the next one, and adds one after the last; in the equation editor, Tab goes to the next empty place.

A formula goes between dollar signs, such as `$x^2$`, written as in the document's language. "Tidy up" puts each shape below the ones that lead to it, and next to the shapes it is joined to; arrows that lead back, as in the loop of a flowchart, are left out of that.

"More options" adds thick lines, dashed and dotted arrows, the exact place of a shape in steps of the grid, and the distances between those steps, with the code beside the preview. "To front" and "To back" choose which of two shapes that overlap is drawn on top. In LaTeX the diagram is drawn with TikZ, in Typst with the package Fletcher. "Insert" writes it to a file of its own, such as `created/diagrams/how-it-goes.tex`, and includes it at the caret, as for tables. To change it later, right-click the line that includes it, or its file, and choose "Edit diagram…".

### Plots

*Insert → Plot…* starts with the formula `x^2`. Type another, such as `2x^2 + sin(x)`, and the range of x it is drawn over. Formulas know x, pi, e, the signs + - * / ^ and brackets, and the functions sin, cos, tan, asin, acos, atan, exp, ln, log (base 10), sqrt and abs; angles are in radians. "Add data from a file…" plots the first two columns of a CSV file, or counts the values of its only column; the buttons below choose other columns. If the first row names the columns, they name the axes. Each series is drawn as a line, points, both, bars, or a histogram, and gets a name in the legend if you give it one. The title and the names of the axes take formulas between dollar signs.

"More options" adds logarithmic axes, the range of each axis, the size of the plot, a colour per series, the look of its marks (a circle, square, triangle, diamond, cross, plus or star, and their size) and of its line (solid, dashed, dotted or dash-dot, its thickness, and whether it curves smoothly through the points), error bars from a column, and the code beside the preview. LaTeX draws the plot with pgfplots, Typst with the package Lilaq. Data files are read when the document compiles, so the plot follows when they change, also without Ream. "Insert" writes the plot to `created/plots`, as for tables, and "Edit plot…" opens it again.

### Figures

*Insert → Figure…* puts pictures side by side, each with a caption of its own under it, such as "(a) Before" and "(b) After", and one caption for them all. "Add pictures…" adds one or more, and you can also drop them on the window. "Side by side" chooses how many go in a row; more go on the next. The list on the right holds the pictures in their order, with their captions: the arrows move one earlier or later, and the bin removes it. Click one to edit it in the large view on the left.

In the large view, choose what dragging does. With "Arrow", drag from where an arrow starts to where it points. With "Text", click where a text goes, and type it in the field below. With "Crop", drag over the part of the picture to keep; what is cut away is shown darker, and a click keeps the whole picture again, as does "Whole picture". Arrows and texts stay where they are on the picture when you crop it. The colours colour the selected arrow or text, and those you draw next. Click an arrow or a text to select it, and drag it to move it. As on the diagram canvas, Delete removes it, the arrow keys move it a little, Ctrl+D (Cmd+D) copies it, Tab goes to the next one, and Ctrl+Z (Cmd+Z) undoes; with nothing selected, Delete removes the picture.

"More options" adds a label for each picture, so that you can refer to one of them, the width of the figure as a part of the width of the text, and the code beside the preview. A reference to a single picture reads "1b" in both languages. LaTeX uses the packages subcaption for the pictures side by side, adjustbox for cropping and TikZ for what is drawn on them, and Ream adds them to the preamble; Typst needs no package. LaTeX reads PNG, JPEG and PDF pictures, and says so if a picture is in another format, such as SVG; Typst also reads GIF, SVG and WebP. The pictures stay where they are: the figure refers to them, so it follows when they change. "Insert" writes the figure to `created/figures`, and "Edit figure…" opens it again.

### Code and algorithms

*Insert → Code or Algorithm…* puts code or an algorithm in a numbered block with a caption. With "Code", choose the language of the code and paste it; selected text in the document starts as the code. With "Algorithm", type the steps one on each line: spaces or tabs in front indent a step, words such as if, then, for, do, while and return are bold, and formulas go between dollars, written as the document's language writes them. "Line numbers" turns the numbers on or off, "First line" gives the number of the first line, and "Marked lines", such as `3-5, 8`, gives those lines a yellow background, by their numbers as shown.

LaTeX gets the packages listings and xcolor for code, and algorithm and algpseudocode for algorithms; Ream adds them to the preamble. listings does not colour Stata, Julia, JavaScript and Rust, and with pdfLaTeX cannot show every letter in code; the window says so. Typst needs no package. "Insert" writes the block to `created/listings`, and "Edit listing…" opens it again. See the [how-to guide](how-to/code-and-algorithms.md).

### Slides

*Insert → Slides…* makes the slides of a talk, in a Typst document or a Beamer document; the templates *Slides in Typst* and *Slides in LaTeX* start with them, and "Edit slides…" opens them again. The list on the left holds the slides: "Add slide" adds one after the selected slide, and the arrows and the bin move and remove it. Each slide has a layout: "Title" (with the title of the talk, subtitle, author, institution, date and a colour for titles and points), "Section", "Outline" (the sections), "Points", "Two columns", "Picture" (with text beside it or alone) and "Key message". In the text, a line that starts with `- ` is a point, `1. ` a numbered one, two spaces in front put it under the one before, `*bold*` is bold, and formulas go between dollars in the document's language. "One point at a time" brings the points up one by one, each on a page of its own. "Notes" are for the speaker. The preview shows the selected slide, made by Typst.

"Insert" writes the slides to `created/slides`, and copies pictures from outside the project into `pictures`. LaTeX gets Beamer frames, with the notes in `\note`; Typst gets pages of 16:9, with no package.

*Document → Present Slides* (F5) shows the PDF as slides, from the first page: the preview of the document, or a PDF file that is open. When its pages are higher than wide, Ream asks first. With two screens the slides fill the other one and the speaker's view, with the next slide, the notes, a clock, the time on this slide and a strip of slides to click, is on this one; S swaps the two, and D moves the slides to the next screen. With one screen, S switches between the two. On Linux with Wayland, such as GNOME, Ream cannot choose a screen: the slides open in a window that you drag to the projector, and F makes it full screen. → and Space go on, ← goes back, a number and Enter go to that slide, B shows black, F switches full screen, R starts the clock from zero, and Esc stops. *Document → Rehearse Slides* shows the speaker's view in a window, with the time spent on each slide. The notes show when the main file includes one set of slides from Ream and nothing else that makes pages. See the [how-to guide](how-to/slides.md).

### Page design

*Document → Page Design…* designs the pages of the whole document: the paper (A4, A5 or Letter, and two-sided for printing on both sides), the four margins in centimetres, the font (Computer Modern, Libertinus or a sans serif: in Typst Source Sans 3, which Ream offers to download) and its size (10, 11 or 12 points), the line spacing (single, one and a half, or double), the header and footer, the font and colour of headings, and a title page with a title, subtitle, author, kind of work, supervisor, institution and date. In a header or footer, `{page}` is the page number, `{chapter}` the chapter and `{title}` the title. The right side shows the first pages of a sample text, made by Typst.

"Apply" writes the design to `created/page.tex` or `created/page.typ` next to the main file, and has the main file read it after its own settings, so the design wins: LaTeX with `\input{created/page}` at the end of the preamble and the packages it needs, Typst with `#show: page-design`. The title page goes in with `\reamtitlepage` or `#title-page()`. The thesis templates come with a design. Choosing the menu again opens the design as it is. The LaTeX design is for the standard classes. See the [how-to guide](how-to/page-design.md).

### Equations

*Insert → Equation…* (Ctrl+Shift+E) shows the formula you are writing as it will look. Click a symbol to put it at the caret, or a template, such as a fraction, to put what you selected in its first place; Tab goes on to the next empty place. "Matrix" puts in a matrix of the size you choose, and "Steps lined up at =" a derivation whose lines line up at their equals signs. What you write is the document's own code, so the equation reads the same as one typed by hand, and selected text opens in the editor to be changed. To change an equation that is already there, put the caret in it and choose "Edit equation…" in the status bar or by right-clicking it; it opens with its place and label, and "Insert" puts it back where it was.

Choose whether the equation goes in the line of text, on a line of its own, or on its own line with a number and a label to refer to it by. Ream adds the packages it needs, such as amssymb for `\mathbb`, to the preamble.

### Images and other files

The start page lists the folders that you had open before.

Click an image or a PDF figure in the file list to look at it, with the same zoom keys as the preview. "Insert into …" at the bottom puts it at the caret of the document that was open before. Videos show their length and a still picture, which needs [ffmpeg](https://ffmpeg.org) except on macOS. Sounds show their length. "Play" opens either in another program, as you can with other files.

You can also drag files from the list, or from outside Ream, into the text. Pasting a screenshot or copied files does the same. Files from outside are copied into the project, into a folder such as `figures` or `images` if there is one. What the compiler cannot read is converted beside the original: SVG to PDF for LaTeX, for example. Files dropped on the file list are only copied.

CSV and TSV files open as a table; "Edit as text" opens them in the editor. Inserted into Typst, the table reads the file, so it follows changes. For LaTeX, the cells are copied into the document, up to 200 rows. Fonts show a sample of their letters. EPS figures are shown if [Ghostscript](https://www.ghostscript.com) is installed.

## When something does not work

**Ream closed by itself.** It keeps what you had not saved and offers it back at the next start. It also writes a report of the error, and offers in the status bar to open it as an issue on GitHub. You see the report there before you send it, and nothing is sent without you. The reports stay on your computer, in the folder for Ream's data (below).

**The window stays empty or does not open on Linux.** Ream draws with Vulkan, or with OpenGL where there is no Vulkan. Without a graphics card, or in a virtual machine, it needs the software drivers of Mesa: `mesa-vulkan-drivers` or `mesa-libEGL` on Fedora and RHEL, `mesa-vulkan-drivers` or `libegl-mesa0` on Debian and Ubuntu, `vulkan-swrast` or `mesa` on Arch. The packages of Ream recommend them.

**It says it cannot find a font.** The interface needs at least one common font, such as DejaVu Sans; the packages bring it. For a document, Ream offers to download fonts that are free and missing, into the project's folder `fonts`.

**LaTeX documents with `biblatex` fail.** Biber, which Tectonic needs for them, is not made for Linux on ARM. On Fedora, RHEL and Arch Linux it also needs the package `libxcrypt-compat`.

**macOS or Windows refuse to open Ream.** It is not signed with a paid certificate: see [macOS and Windows](#macos-and-windows).

**Starting over.** Ream keeps its settings in one file and everything else in one folder. Close Ream and remove them to start as new:

| System | Settings | Data: downloads, unsaved text, reports |
| --- | --- | --- |
| Linux | `~/.config/ream/settings.json` | `~/.local/share/ream` |
| macOS | `~/Library/Application Support/ream/settings.json` | `~/Library/Application Support/ream` |
| Windows | `%APPDATA%\ream\settings.json` | `%LOCALAPPDATA%\ream` |

Projects keep what belongs to them in their own folder `.ream`, such as comments and the versions of the history.

**Still stuck?** *Help → Report a Problem…* opens a new issue on GitHub.
