# Writing a thesis

At the end you have a thesis project with a title page, a table of contents, a file for each chapter, references between chapters that stay right when you rename them, and a named version you can go back to. The same steps work for a long report or a paper.

New to Typst or LaTeX? Do [your first document](first-document.md) first; it takes ten minutes.

## 1. Start from the template

1. Optional, but worth it: *File → Settings…*, page *Working together*, *Your name*. The template puts it on the title page.
2. *File → New from Template…* (Ctrl+Shift+N) and choose *Thesis in Typst* or *Thesis in LaTeX*. (The list also has templates from Typst Universe, once Ream has reached it.)
3. Choose where the project goes and its folder name, such as `thesis` in your documents. Ream makes the folder and opens it.

You get:

| File | What it is |
| --- | --- |
| `main.typ` or `main.tex` | The main file: abstract, table of contents, and one line per chapter that includes it. |
| `created/page.typ` or `created/page.tex` | The design of the pages: paper, margins, spacing, page numbers and the title page. Change it with *Document → Page Design…*. |
| `chapters/introduction` … `chapters/conclusion`, `chapters/appendix` | One file per chapter, with a few lines to replace. |
| `references.bib` | The bibliography, in BibTeX, which both languages read. |

4. Choose *Document → Page Design…*. Under *Title page*, replace *The Title of Your Thesis*, the degree, the supervisor and the university, and click *Apply*. The same window changes the margins, the font, the spacing, and what is above and below each page; see [Page design](page-design.md).

The file list is on the left. Click a chapter to open it, or Ctrl+click (⌘+click on macOS) its `#include` or `\input` line in the main file: the preview still shows the whole thesis, built from the main file. Ctrl+click on other text, or Ctrl+Shift+J for the place of the caret, shows it there. In Typst the template tells Ream which file is the main one; in LaTeX Ream finds it from the `\input` lines. If it ever shows the wrong preview, right-click the main file and choose *Main file*.

Typst shows each change at once. LaTeX builds when you save (Ctrl+S); the build includes what you changed in other open chapters.

## 2. Add a chapter

1. Right-click the `chapters` folder, choose *New file…*, type a name such as `discussion.typ` or `discussion.tex`, and *Create*.
2. Start it with a heading and a label, so that other chapters can refer to it:

   Typst:

   ```typst
   = Discussion <ch:discussion>
   ```

   LaTeX:

   ```latex
   \chapter{Discussion}
   \label{ch:discussion}
   ```

3. In the main file, include it where it belongs, after the results:

   Typst: `#include "chapters/discussion.typ"`

   LaTeX: `\input{chapters/discussion}`

The order of these lines is the order of the chapters.

## 3. Find your way: the outline

*View → Outline* shows the headings of the whole thesis below the file list, from every chapter file, in order. Click one to go there. Ctrl+Shift+G (*Document → Go to Heading…*) does the same from the keyboard: type a few letters of the heading and press Enter.

## 4. Refer to chapters, figures and tables

Labels name a place; references print its number, which stays right when chapters move.

1. Put the caret where the reference goes, for example in the introduction.
2. *Insert → Reference…* (Ctrl+Shift+R) lists all labels of the project. Type a few letters, such as `disc`, and press Enter. Ream writes `@ch:discussion` in Typst, or `\ref{ch:discussion}` in LaTeX (or `\cref` or `\autoref`, if the document already uses those more).
3. To rename a label everywhere, put the caret on it or on a reference to it, press F2 and type the new name. Every chapter that uses it changes too.

Citations work the same way: *Insert → Citation…* (Ctrl+Shift+C) lists the sources in `references.bib`. To add a source, see [sources and language](sources-and-language.md).

Tables, figures, plots and diagrams made with Ream's own editors get a label field of their own; see the [how-to guides](README.md).

## 5. Keep versions and backups

Before you send a draft to your supervisor, keep a version of the whole project under a name:

1. *File → History…*.
2. Type a name, such as "Sent to my supervisor, 1 March", and click *Keep this version*.

Later, in the same window:

- *Compare* lists what changed since then, file by file. *Show* shows the changes of one text file, and *Restore* brings back that one file as it was.
- *Go back…* makes the whole project as it was in that version. It asks again (*Go back: sure?*), and keeps how the project is now as a version first, so nothing is lost.

Ream also keeps a version by itself when you open a project that changed more than a day ago. Versions are kept in the project, in `.ream/history`, so they move with the folder. That is not a backup: if the disk breaks, they go with it.

For a backup, *File → Export Backup…* writes the whole project into one zip file. Put it on a USB stick or in your cloud storage now and then. For more, [Git](git-and-github.md) keeps every version on a server such as GitHub.

## When it does not work

- **A chapter shows its own preview, or none.** Right-click the main file in the file list and choose *Main file*. In LaTeX, a line `% !TEX root = ../main.tex` at the top of a chapter does the same.
- **A reference shows `??` in LaTeX.** LaTeX needs two runs to number references; Ream does them, but a label that does not exist stays `??`. Check the spelling with *Insert → Reference…*.
- **A reference is an error in Typst.** Typst stops at a label that does not exist. The problem below the text names it.
- **The new chapter does not appear.** It is not included yet: add the `#include` or `\input` line of step 2.
- **The bibliography is empty in LaTeX.** The template uses `natbib`, which needs BibTeX; Ream runs it. A source shows only once it is cited.
