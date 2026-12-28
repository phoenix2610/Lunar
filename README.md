<p align="center">
  <img src="lunar.svg" width="112" alt="lunar logo">
</p>

<h1 align="center">lunar</h1>

<p align="center">
  A glass file manager, written in Rust.<br>
  Tabs · split view · scrubbable video previews · an embedded terminal · language logos for your code.
</p>

![lunar in Details view, a Rust file selected and previewed in the details pane](docs/screenshots/details.png)

A file manager for Linux, laid out like Windows 11's Explorer: tabs, an address bar with
breadcrumbs and search, a command bar, a sidebar, the file view, a slim details pane and a status bar.
The look is lunar's own: native GTK3 + cairo, clear glass tinted with **Nautilus's palette** (Catppuccin
Mocha, mauve accent), white type, and icons drawn in colour.

## Screenshots

| | |
|---|---|
| ![Icons view of a Pictures folder with thumbnails and a large preview](docs/screenshots/icons.png) | ![Videos view with resolution tags, durations and a scrub bar](docs/screenshots/videos.png) |
| **Icons**: thumbnails, with a large preview and image details on the right | **Videos**: 16:9 frames tagged 4K / 1440p / 1080p; hover and move across a frame to scrub |
| ![Split view: Projects in Details on the left, Pictures in Icons on the right](docs/screenshots/split.png) | ![The embedded terminal open under the file view](docs/screenshots/terminal.png) |
| **Split view** (`Ctrl+\`): two folders side by side; drag across to copy | **Terminal** (`F12`): a zsh pane that can follow the folder you're in |

<p align="center">
  <img src="docs/screenshots/bulk-rename.png" width="420" alt="Bulk Rename dialog previewing night-sky-01.jpg → moon-01.jpg">
  <br><em>Bulk Rename (<code>F2</code> with several files selected): find/replace, numbering and case, with a live preview</em>
</p>

| | |
|---|---|
| ![Right-click a Markdown file, Convert To, PDF: the PDF appears beside it](docs/screenshots/convert-md-to-pdf.gif) | ![Image Tools, Compress to a Size: a 1.5 MB 4K PNG becomes 297 KB](docs/screenshots/compress-image.gif) |
| **Convert To**: right-click `Lunar guide.md` › Convert To › PDF, and the PDF lands next to it | **Compress to a Size…**: a 1.5 MB 4K PNG asked to fit 0.3 MB comes out at 297 KB |

The screenshots are rendered by lunar itself (`LUNAR_SNAPSHOT`, see [Run](#run)) from a demo home folder;
the two clips are recordings of real runs (the compression wait is shown at 4×).

## Files

lunar is written in Rust. The launcher (`lunar`) runs the release build, `rs/target/release/lunar`.

| | |
|---|---|
| `rs/` | the app (GTK3, gtk-rs): `cargo build --release` → `rs/target/release/lunar`; `cargo test` runs the tests. Cargo lives in `~/.cargo/bin` |
| `rs/icon_section/icons/` | language and tool logos from [devicon](https://github.com/devicons/devicon) (MIT, licence beside them), compiled into the binary. `rs/src/iconic.rs` says which file or folder gets which logo; to add one, map it there and rerun `python3 -I rs/tools/devicon-sync.py <devicon checkout>` (its header has the clone command) |
| `lunar` | the launcher: runs the release build, and says how to build it if it's missing |
| `install.sh` | make lunar the default file manager (`--uninstall` hands it back); `--picker` makes it the file picker too (`--no-picker` undoes it) |

## The palette

Taken from the GTK4 theme Nautilus wears here (`~/.config/gtk-4.0/gtk.css`):
window `#1e1e2e` · sidebar/headerbar `#181825` · menus `#313244` (+10% mauve so they stay purple over
the compositor blur) · text `#eff1f5` · accent mauve `#cba6f7` · red `#f38ba8` · yellow `#f9e2af` ·
green `#a6e3a1`. The terminal and the code preview use the Catppuccin Mocha ANSI / syntax colours.
Glass strength is still `Ctrl+=` / `Ctrl+-` / `Ctrl+0`.

## Default file manager

`./install.sh` (already run) sets:

- **folders** → `lunar.desktop` (`xdg-open`, "Open folder", Open With…)
- **`org.freedesktop.FileManager1`** → "Show in folder" in browsers and other apps opens lunar.
  A running Nautilus/Thunar keeps that name until it exits (`nautilus -q`, or next login).
- a `lunar` command in `~/.local/bin`, and a launcher entry with a *New Window* action.
- Hyprland: `$fileManager` in `~/.config/hypr/conf/programs.conf` (Super+E).

lunar is one process with any number of windows: launching it again — or `Ctrl+N` — opens another
window in the running instance. `lunar --service` runs it windowless for D-Bus activation.
`lunar --pick-folder OUT [--pick-start DIR]` opens a window with a *Choose* bar and writes the chosen folder
(or nothing, if closed) to the file `OUT` — cide's Ctrl+K Ctrl+O uses it as its folder chooser.

## File picker

`./install.sh --picker` makes lunar the "Open file" / "Save as" / "Choose folder" dialog for the apps
listed in `picker_apps` in `~/.config/lunar.json`. By default that's Brave, Chrome, Chromium, VS Code
and Antigravity. Every other app keeps the GTK dialog: lunar passes those requests to it unchanged.
The picker is a normal lunar window with a bar along the bottom, so search, Recent, the sidebar and
the views all work in it.

- **Open**: double-click or `Enter` picks a file; `Ctrl`/`Shift`-click picks several, then
  `Ctrl+Enter` or *Open*. An upload that doesn't name a start folder opens on Recent.
- **Save**: type a name (the stem comes pre-selected), then `Enter`. A name that already exists asks
  before replacing. Typing a folder name enters that folder.
- **Folder**: open the folder, then `Ctrl+Enter` or *Choose*.
- The site's file types appear as a drop-down when there's more than one. `Esc` cancels.
  The next picker starts in the folder you last picked from.

How it works: xdg-desktop-portal sends file dialogs to one backend. `--picker` adds a `lunar.portal`
backend for FileChooser only in `~/.local/share/xdg-desktop-portal/portals`, with a systemd drop-in
pointing the portal at that folder. With that drop-in set, the portal reads its config only from that
folder, so the routing goes there too: `<desktop>-portals.conf` (your own or the system's, plus the
FileChooser line), and the same in `portals.conf` for logins where the portal starts before the
desktop name is known. Then it restarts the portal. lunar tells the apps apart by the program behind
each request. Apps that were already open may need a restart before they show the new picker. On Hyprland, a `lunar-picker` window
rule (title ends in "— Lunar") floats pickers centred at 1240×780.

## Layout

- **Tabs**: `Ctrl+T` opens one, `Ctrl+W` closes it (closing the last tab closes the window), and
  `Ctrl+Shift+T` brings back the last tab you closed. Middle-click a folder to open it in a background tab.
- **Address bar**: back, forward, up, refresh. The breadcrumbs start at Home (or System, outside home).
  Each `›` opens a menu of that folder's subfolders, and the first one lists your places and drives. The
  `⌄` at the end lists recent folders. Click the empty part of the bar, `Ctrl+L` or `Alt+D` to type a path.
- **Search** (`Ctrl+F` / `Ctrl+E`) runs a recursive name search under the current folder (`fd`).
  Results show where each file lives, and `Esc` returns to the folder.
- **Command bar**: New, then cut, copy, paste, rename and trash, then Sort, View and `⋯` (more). On the
  right are the Split, Terminal and Details toggles.
- **Updates**: the small status-bar icon next to the view toggles checks GitHub's latest Lunar
  release in the background on launch (and via `F9` or `⋯` → *Check for Updates…*). A dot appears
  on it when a newer release is available; clicking downloads the `lunar` binary in a themed dialog
  with a progress bar, verifies its SHA-256 and replaces the running executable. *Restart Now*
  relaunches into it.
- **Split view** (`Ctrl+\`, or Split in the command bar): two folders side by side. Each pane has a title
  with its path, an item count and a `×`; the active one is highlighted and the other's selection goes
  grey. The address bar, sidebar, details pane and status bar follow the active pane. `Tab` or a click
  switches pane. Drag between panes to move (Ctrl: copy, Ctrl+Shift: link), or press `Shift+F5` / `Shift+F6` to copy /
  move the selection into the other pane's folder (also in the right-click menu). Each pane shows one of
  your tabs, so clicking a tab puts it in the active pane. Closing the split keeps the pane you're in.
- **Details pane** (`Alt+P`) is 284 px wide (256 px on narrower windows). It shows a large preview of the
  selection (image, video still, code or folder) with its details: type, size, dimensions, duration,
  codecs, times, permissions. With nothing selected it summarises the folder. Below 1100 px wide it
  folds away.
- **Status bar**: item count, selection and its size, job progress, and the view switcher.
- **Terminal** (`F12`) is hidden until you ask for it, and lunar remembers whether it was open.

## Views

| | | |
|---|---|---|
| **Details** | `Ctrl+1` | columns: name, date modified, type, size |
| **Icons** | `Ctrl+2` | thumbnails for pictures, colour icons for the rest |
| **Videos** | `Ctrl+3` | 16:9 frames with duration and resolution tags (4K / 1440p / 1080p …) and a line of size, fps and date. Hover a frame and move across it to scrub through the video |

lunar picks the view for each folder. Your Videos folder, or a folder that is mostly videos, opens as
Videos. A folder that is mostly pictures opens as Icons. Everything else opens as Details. If you pick
a view yourself (View menu, `Ctrl+1/2/3`, `Ctrl`+wheel, or the switcher in the status bar), lunar
remembers it for that folder.

## Sidebar

- **Home** and **Recent** (GTK's recently-used files, with today's count).
- **Your folders**: Desktop, Documents, Downloads (with a count of new downloads), Pictures, Music and
  Videos, plus any pinned folders (GTK bookmarks, shared with other GTK file managers). `Ctrl+D` pins
  the current folder, and right-click unpins it.
- **This PC** shows your drives with usage bars and free space. Unmounted volumes are listed too and
  mount when clicked. Removable drives get an eject button.
- **Network** shows GVfs network mounts, plus Google Drive, WhatsApp and any other cloud or messaging app
  in your launcher. Clicking one opens it in a window of its own beside lunar (see *Run*).
- **Trash** shows its item count.

Click **This PC** or **Network** to collapse the section. Middle-click any entry to open it in a new tab.
Drag files or folders onto a place, bookmark, mounted drive or Trash to move them there.

## File operations

- **Copy / move / link / trash / delete** run on a worker thread. Progress, speed and `✕ CANCEL` sit in
  the status line; the pasted files end up selected.
- **Drag and drop**: drag selected files or folders onto another pane, tab, breadcrumb, sidebar place,
  bookmark, mounted drive, or Trash — even into another Lunar window. Drops inside lunar move by
  default (`Ctrl` copies, `Ctrl+Shift` links). A compact glass card (same tint and `glass` opacity as
  the main window) lifts with the selection, targets fill like a selection, and drops settle with a
  quick flash; the system reduce-motion setting is honored. Drops from other apps copy by default
  (`Shift` moves). Hold a dragged file over another tab for 0.5 s and Lunar enters that tab so you
  can drop into a folder inside it.
- **Name clashes** ask once — *Replace* (*Merge* for folders), *Keep Both* (`name (copy 2).ext`), *Skip*
  — with "apply to all". Copying into the same folder keeps both automatically.
- Folders merge, symlinks stay symlinks, a folder can't be put inside itself, read-only folders delete.
- **Trash** uses the freedesktop trash; where a drive has none, lunar offers to delete instead.
- **Rename** (F2) selects the stem, not the extension. With several files selected it opens
  **Bulk Rename**: find/replace (regex optional), prefix/suffix, numbering, case, with a live preview
  and clash detection; swaps like `a↔b` work.
- **Properties** (Alt+Enter): type, size (folders counted in the background), times, link target,
  owner, editable permissions, and the default app for the file type.
- **Right-click**: Open With (+ *Other Application…*), Extract Here / Extract to a folder for archives,
  your custom actions, Send To, Cut / Copy / Copy Path / Paste, Trash, Delete, Rename, Open in New
  Tab / Window, Pin to Sidebar, Properties.
  Right-clicking empty space adds View, Sort By and Create Folder / Document (from `~/Templates` too).
- **Archives**: double-clicking a zip, tar, 7z, rar, deb, rpm, iso, jar or wheel extracts it into a
  folder beside the archive; right-click also offers *Extract Here* and *Extract to “name/”*. This
  uses `unzip`, `bsdtar` / `tar`, or `7z` (whichever is installed). Progress is shown in the status
  bar; Cancel stops the extractor and removes a destination folder it created. Encrypted archives
  aren't supported yet.
- **Convert** (right-click): *Convert To* offers only what your installed tools can do — documents
  (Markdown, HTML, Word, ODT, RTF, LaTeX, EPUB … ↔ each other and PDF) via pandoc and LibreOffice,
  spreadsheets and slides via LibreOffice, PDF → Word / EPUB / Markdown / text via Calibre and poppler,
  e-books via Calibre, images via ImageMagick (HEIC, AVIF, SVG in), audio and video via ffmpeg.
  *PDF Tools*: **Compress to a Size…** (say 40 MB → 25 MB: Ghostscript lowers image resolution and
  quality only as far as needed to fit, text stays sharp), three quick compression levels, merge,
  split into pages, pages to images.
  *Video Tools*: **Compress to a Size…** (two-pass H.264 at exactly the bitrate that fits; the
  resolution drops only when needed) and quick 720p / 1080p / full-size presets. *Image Tools*:
  **Compress to a Size…** (photos keep their format and lose quality, then dimensions; PNG / BMP /
  TIFF become an optimised PNG) and combine images into one PDF.
  Results land next to the original (`name.docx`, or `name (converted).docx` if taken) — nothing is
  ever overwritten — with progress and `✕ CANCEL` in the status line.
- **Clipboard** uses `x-special/gnome-copied-files`, so copy/paste works with Nautilus, Nemo, Thunar.
- **Opening files** never picks a web browser for a non-web file; lunar prefers real viewers/editors,
  and terminal editors (nvim) open inside lunar's terminal.
- Thumbnails come from the shared freedesktop cache (tumbler, if you have it). Video stills and scrub
  frames come from `ffmpegthumbnailer` / `ffmpeg`, and are cached in `~/.cache/lunar/`.

### Custom actions and Send To

- Custom actions live in `~/.config/lunar/actions.xml` (name, command with `%f %F %u %U %d %D %n %N`,
  file-type tags, patterns, range, submenu). On first run lunar copied your old `~/.config/Thunar/uca.xml`
  there once; it never reads Thunar's file again.
- **Send To**: Mail Recipient (`xdg-email`), Bluetooth (`blueman-sendto`), Desktop (link), mounted
  removable drives (copy), plus any `.desktop` file you drop in `~/.local/share/lunar/sendto/`.

## Keys

| Files | | Tabs, views, panes | |
|---|---|---|---|
| arrows (+Shift) · `Ctrl+A` | move / extend · select all | `Ctrl+T` · `Ctrl+W` | new tab · close tab |
| `Enter` · double-click | open | `Ctrl+Tab` · `Ctrl+PgUp / PgDn` | next / previous tab |
| `Ctrl+C / X / V` | copy / cut / paste | `Ctrl+Shift+T` | reopen closed tab |
| `Delete` · `Shift+Delete` | trash · delete | `Ctrl+1 / 2 / 3` · `Ctrl`+wheel | Details · Icons · Videos |
| `F2` | rename (bulk if several) | `Alt+P` | details pane |
| `Ctrl+Shift+N` · `Alt+Enter` | new folder · properties | `Ctrl+L` · `Alt+D` | type a location |
| `Ctrl+N` | new window | `Ctrl+F` · `Ctrl+E` | search |
| `Backspace` · `Alt+← → ↑` | parent · history | `F5` · `Ctrl+R` | refresh |
| type · `Esc` | filter · clear | **Terminal** | |
| `Ctrl+H` | hidden files | `F12` · `F4` | show / hide · `cd` here |
| `Ctrl+D` | pin folder to the sidebar | `Ctrl+`` · `Tab` | files ⇄ terminal (`Tab` switches pane in split view) |
| | | `F9` | check for updates |
| `Ctrl+= / - / 0` | glass tint | `Ctrl+Shift+C / V` | copy / paste (files paste as quoted paths) |
| | | `Ctrl+Shift+L` | link: files follow terminal `cd` |
| **Split view** | | | |
| `Ctrl+\` | split / unsplit | `Tab` · click | other pane |
| `Shift+F5` · `Shift+F6` | copy · move into the other pane's folder | `×` · middle-click a pane's title | close that pane |
| **Sidebar** | | | |
| `Ctrl+B` | files ⇄ sidebar | `↑ ↓` · `PgUp / PgDn` · `Home / End` | move |
| `Enter` | open, back to the files | `→` · `Space` | open, stay in the sidebar |
| `Ctrl+Enter` | open in a new tab | `←` · `→` on This PC / Network | collapse · expand (`←` on a drive jumps to its section) |
| `Delete` | unpin a pinned folder | `Esc` · `Tab` | back to the files |

Drag rows out to a browser or the terminal; drop files in to copy (Shift: move, Ctrl+Shift: link).
Settings persist in `~/.config/lunar.json`.

## Run

Needs `vte3` (`sudo pacman -S vte3`). `lunar [folder|file]`, the launcher, or Super+E.
Conversions and compression use optional command-line tools (pandoc, LibreOffice, Calibre, Ghostscript,
poppler, ImageMagick, ffmpeg): [`requirements.txt`](requirements.txt) lists what each one enables and the
package names.
lunar tiles like any other app (no float/size rule in `~/.config/hypr/conf/windowrule.conf`; its dialogs
float on their own). Below 1100px wide (for example, tiled next to Drive) the details pane folds away and
the sidebar slims down.

**Cloud** entries open *here*: click Google Drive / WhatsApp and lunar launches it in a window of its own
(`--new-window` for browser launchers, so it doesn't just add a tab to Opera on another workspace), moves
it to lunar's workspace and focuses it — the tiler puts it beside lunar, so files can be dragged across.
Clicking again brings the same window back.

**Terminal**: lunar sets `LUNAR=1`; `~/.zshrc` reads it and shows a quiet prompt (no pokemon-colorscripts,
no oh-my-posh). Other terminals are unaffected.

`LUNAR_SNAPSHOT=/tmp/x.png [LUNAR_SNAPSHOT_BG=wall.png] [LUNAR_SIZE=1848x1066] ./lunar` renders the window
to a PNG and exits (`LUNAR_SNAPSHOT_KEEP=1` keeps it running afterwards).
