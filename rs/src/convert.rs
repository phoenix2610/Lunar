//! File conversion: the Convert To and PDF / video tools menus, and running them.
//!
//! Offers only what the installed tools can do (pandoc, LibreOffice, Calibre, Ghostscript, poppler,
//! ImageMagick, ffmpeg). Every tool works inside a private hidden folder next to the source, reading
//! a symlink with a plain name (so odd file names can't be mistaken for options or format prefixes),
//! and results are moved into place under names that never replace an existing file.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

use gtk::gio;
use gtk::prelude::*;

use crate::fileops::rename_noreplace;
use crate::model::{file_name, parent};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fam {
    Markup,
    Office,
    Sheet,
    Slides,
    Pdf,
    Image,
    Video,
    Audio,
    Ebook,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Strong,
    Balanced,
    Light,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Op {
    /// Convert each file to this extension.
    To(&'static str),
    /// Each PDF's pages as images ("png" or "jpg") in a new folder.
    Images(&'static str),
    /// Smaller PDF (Ghostscript) or video (H.264).
    Compress(Level),
    /// PDF at most this many bytes (Ghostscript, best quality that fits). 0 = ask the user first.
    Shrink(u64),
    /// Selected PDFs, in order, into one.
    Merge,
    /// Each PDF into one file per page, in a new folder.
    Split,
    /// Selected images, in order, into one PDF.
    Combine,
}

impl Op {
    /// One run over all the files (merge / combine) instead of one run per file.
    pub fn whole_batch(&self) -> bool {
        matches!(self, Op::Merge | Op::Combine)
    }
    pub fn verb(&self) -> &'static str {
        match self {
            Op::To(_) | Op::Images(_) => "Converting",
            Op::Compress(_) | Op::Shrink(_) => "Compressing",
            Op::Merge | Op::Combine => "Combining",
            Op::Split => "Splitting",
        }
    }
    pub fn done_verb(&self) -> &'static str {
        match self {
            Op::To(_) | Op::Images(_) => "converted",
            Op::Compress(_) | Op::Shrink(_) => "compressed",
            Op::Merge | Op::Combine => "combined",
            Op::Split => "split",
        }
    }
}

/// What a run produced, plus anything the user should know about it.
#[derive(Debug, Default)]
pub struct Done {
    pub files: Vec<PathBuf>,
    pub note: Option<String>,
}

impl Done {
    fn of(files: Vec<PathBuf>) -> Done {
        Done { files, note: None }
    }
}

#[derive(Debug)]
pub enum Err {
    Cancelled,
    Msg(String),
}

fn msg<T>(s: impl Into<String>) -> Result<T, Err> {
    Err(Err::Msg(s.into()))
}

impl From<std::io::Error> for Err {
    fn from(e: std::io::Error) -> Self {
        Err::Msg(crate::fileops::io_msg(&e))
    }
}

/// Lower-case extension with common spellings folded together (jpeg → jpg, htm → html, …).
pub fn ext_of(p: &Path) -> String {
    let e = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match e.as_str() {
        "jpeg" | "jfif" | "jpe" => "jpg".into(),
        "tif" => "tiff".into(),
        "htm" | "xhtml" => "html".into(),
        "markdown" | "mkd" => "md".into(),
        "latex" => "tex".into(),
        "oga" => "ogg".into(),
        "heif" => "heic".into(),
        _ => e,
    }
}

pub fn family(p: &Path) -> Option<Fam> {
    Some(match ext_of(p).as_str() {
        "md" | "txt" | "html" | "rst" | "org" | "tex" | "ipynb" | "typ" | "adoc" | "asciidoc" | "textile" | "wiki" | "mediawiki" | "dj" | "djot" | "opml" => Fam::Markup,
        "docx" | "doc" | "odt" | "rtf" | "wpd" | "fodt" | "dotx" | "dot" | "pages" => Fam::Office,
        "xlsx" | "xls" | "ods" | "csv" | "fods" | "numbers" => Fam::Sheet,
        "pptx" | "ppt" | "odp" | "pps" | "ppsx" | "fodp" | "key" => Fam::Slides,
        "pdf" => Fam::Pdf,
        "png" | "jpg" | "webp" | "gif" | "bmp" | "tiff" | "avif" | "heic" | "ico" | "svg" | "jxl" | "tga" | "psd" => Fam::Image,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "mpg" | "mpeg" | "wmv" | "flv" | "3gp" | "ts" | "mts" | "m2ts" | "ogv" => Fam::Video,
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "aiff" | "aif" | "alac" => Fam::Audio,
        "epub" | "mobi" | "azw" | "azw3" | "fb2" | "lit" | "pdb" | "djvu" => Fam::Ebook,
        _ => return None,
    })
}

pub fn label(ext: &str) -> &'static str {
    match ext {
        "pdf" => "PDF",
        "docx" => "Word (.docx)",
        "doc" => "Word 97–2003 (.doc)",
        "odt" => "OpenDocument Text (.odt)",
        "rtf" => "Rich Text (.rtf)",
        "html" => "Web Page (.html)",
        "md" => "Markdown (.md)",
        "txt" => "Plain Text (.txt)",
        "epub" => "EPUB E-book",
        "tex" => "LaTeX (.tex)",
        "rst" => "reStructuredText (.rst)",
        "org" => "Org Mode (.org)",
        "pptx" => "PowerPoint (.pptx)",
        "odp" => "OpenDocument Slides (.odp)",
        "xlsx" => "Excel (.xlsx)",
        "ods" => "OpenDocument Sheet (.ods)",
        "csv" => "CSV",
        "png" => "PNG",
        "jpg" => "JPEG",
        "webp" => "WebP",
        "avif" => "AVIF",
        "gif" => "GIF",
        "tiff" => "TIFF",
        "bmp" => "BMP",
        "ico" => "Icon (.ico)",
        "mp4" => "MP4 Video",
        "webm" => "WebM Video",
        "mkv" => "MKV Video (no re-encode)",
        "mp3" => "MP3 Audio",
        "m4a" => "M4A Audio",
        "wav" => "WAV Audio",
        "flac" => "FLAC Audio",
        "ogg" => "Ogg Vorbis Audio",
        "opus" => "Opus Audio",
        "azw3" => "Kindle (.azw3)",
        "mobi" => "Kindle (.mobi)",
        _ => "",
    }
}

/// Formats pandoc reads directly.
fn pandoc_reads(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "md" | "txt" => "markdown",
        "html" => "html",
        "rst" => "rst",
        "org" => "org",
        "tex" => "latex",
        "ipynb" => "ipynb",
        "typ" => "typst",
        "adoc" | "asciidoc" => "asciidoc",
        "textile" => "textile",
        "wiki" | "mediawiki" => "mediawiki",
        "dj" | "djot" => "djot",
        "opml" => "opml",
        "docx" => "docx",
        "odt" => "odt",
        "rtf" => "rtf",
        "epub" => "epub",
        _ => return None,
    })
}

/// Target formats for a file of this family / extension, and the tools each needs.
fn targets(fam: Fam, ext: &str) -> Vec<(&'static str, &'static [&'static str])> {
    const PANDOC: &[&str] = &["pandoc"];
    const OFFICE: &[&str] = &["soffice"];
    const BOTH: &[&str] = &["pandoc", "soffice"];
    const CALIBRE: &[&str] = &["ebook-convert"];
    const MAGICK: &[&str] = &["magick"];
    const FFMPEG: &[&str] = &["ffmpeg", "ffprobe"];
    let mut v: Vec<(&'static str, &'static [&'static str])> = match fam {
        Fam::Markup => {
            let mut v = vec![("pdf", BOTH), ("docx", PANDOC), ("odt", PANDOC), ("html", PANDOC), ("md", PANDOC), ("txt", PANDOC), ("epub", PANDOC), ("rtf", PANDOC), ("tex", PANDOC), ("rst", PANDOC), ("org", PANDOC)];
            if ext == "md" {
                v.push(("pptx", PANDOC));
            }
            v
        }
        Fam::Office => {
            // pandoc reads docx/odt/rtf itself; older formats go through LibreOffice first.
            let via = if pandoc_reads(ext).is_some() { PANDOC } else { BOTH };
            vec![("pdf", OFFICE), ("docx", OFFICE), ("odt", OFFICE), ("doc", OFFICE), ("rtf", OFFICE), ("txt", OFFICE), ("html", via), ("md", via), ("epub", via)]
        }
        Fam::Sheet => vec![("xlsx", OFFICE), ("ods", OFFICE), ("csv", OFFICE), ("pdf", OFFICE), ("html", OFFICE)],
        Fam::Slides => vec![("pdf", OFFICE), ("pptx", OFFICE), ("odp", OFFICE)],
        Fam::Pdf => vec![("docx", CALIBRE), ("epub", CALIBRE), ("md", CALIBRE), ("txt", &["pdftotext"]), ("html", &["pdftohtml"])],
        Fam::Image => ["png", "jpg", "webp", "avif", "gif", "tiff", "bmp", "ico", "pdf"].iter().map(|e| (*e, MAGICK)).collect(),
        Fam::Video => ["mp4", "webm", "mkv", "gif", "mp3", "m4a"].iter().map(|e| (*e, FFMPEG)).collect(),
        Fam::Audio => ["mp3", "m4a", "wav", "flac", "ogg", "opus"].iter().map(|e| (*e, FFMPEG)).collect(),
        Fam::Ebook => ["epub", "azw3", "mobi", "pdf", "docx", "txt", "md"].iter().map(|e| (*e, CALIBRE)).collect(),
    };
    v.retain(|(t, _)| *t != ext);
    v
}

fn has(tool: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let mut c = CACHE.get_or_init(Default::default).lock().unwrap();
    *c.entry(tool.to_string()).or_insert_with(|| {
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
    })
}

/// A menu row: a label and the operation it starts. `None` is a separator.
pub type Row = Option<(String, Op)>;

pub struct Menus {
    /// "Convert To" rows.
    pub convert: Vec<Row>,
    /// Extra tools for the selection ("PDF Tools", "Video Tools", "Image Tools"), with its title.
    pub tools: Option<(&'static str, Vec<Row>)>,
}

pub fn menus(paths: &[PathBuf]) -> Menus {
    menus_with(paths, &has)
}

fn menus_with(paths: &[PathBuf], has: &dyn Fn(&str) -> bool) -> Menus {
    let mut out = Menus { convert: vec![], tools: None };
    let fams: Vec<Option<Fam>> = paths.iter().map(|p| if p.is_dir() { None } else { family(p) }).collect();
    let Some(Some(fam)) = fams.first().copied() else { return out };
    if fams.iter().any(|f| *f != Some(fam)) {
        return out; // mixed selection: nothing sensible in common
    }
    // A target is offered when it suits every selected file; a file already in that format is skipped.
    let exts: Vec<String> = paths.iter().map(|p| ext_of(p)).collect();
    let mut offer: Vec<&'static str> = vec![];
    let mut cands: Vec<(&'static str, &'static [&'static str])> = vec![];
    for e in exts.iter().map(String::as_str).chain([""]) {
        for c in targets(fam, e) {
            if !cands.iter().any(|(t, _)| *t == c.0) {
                cands.push(c);
            }
        }
    }
    for (t, tools) in cands {
        let suits = exts.iter().all(|e| *e == t || targets(fam, e).iter().any(|(x, _)| *x == t));
        let alone = exts.len() == 1 && exts[0] == t;
        if suits && !alone && tools.iter().all(|x| has(x)) {
            offer.push(t);
        }
    }
    out.convert = offer.into_iter().map(|t| Some((label(t).to_string(), Op::To(t)))).collect();
    let many = paths.len() > 1;
    let mut tools: Vec<Row> = vec![];
    match fam {
        Fam::Pdf => {
            if has("gs") {
                tools.push(Some(("Compress to a Size…".into(), Op::Shrink(0))));
                tools.push(Some(("Compress — Smallest (screen quality)".into(), Op::Compress(Level::Strong))));
                tools.push(Some(("Compress — Balanced (e-book quality)".into(), Op::Compress(Level::Balanced))));
                tools.push(Some(("Compress — Light (print quality)".into(), Op::Compress(Level::Light))));
            }
            let mut more: Vec<Row> = vec![];
            if many && has("pdfunite") {
                more.push(Some((format!("Merge {} PDFs into One", paths.len()), Op::Merge)));
            }
            if has("pdfseparate") {
                more.push(Some(("Split into Single Pages".into(), Op::Split)));
            }
            if has("pdftoppm") {
                more.push(Some(("Pages to PNG Images".into(), Op::Images("png"))));
                more.push(Some(("Pages to JPEG Images".into(), Op::Images("jpg"))));
            }
            if !tools.is_empty() && !more.is_empty() {
                tools.push(None);
            }
            tools.extend(more);
            out.tools = (!tools.is_empty()).then_some(("PDF Tools", tools));
        }
        Fam::Video if has("ffmpeg") && has("ffprobe") => {
            tools.push(Some(("Compress to a Size…".into(), Op::Shrink(0))));
            tools.push(Some(("Compress — Smallest (720p)".into(), Op::Compress(Level::Strong))));
            tools.push(Some(("Compress — Balanced (1080p)".into(), Op::Compress(Level::Balanced))));
            tools.push(Some(("Compress — Light (full size)".into(), Op::Compress(Level::Light))));
            out.tools = Some(("Video Tools", tools));
        }
        Fam::Image if has("magick") => {
            if exts.iter().all(|e| shrinkable_image(e)) {
                tools.push(Some(("Compress to a Size…".into(), Op::Shrink(0))));
            }
            if many {
                tools.push(Some((format!("Combine {} Images into One PDF", paths.len()), Op::Combine)));
            }
            out.tools = (!tools.is_empty()).then_some(("Image Tools", tools));
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Running

/// Run one operation. `srcs` is a single file, or every file for a whole-batch op (merge/combine).
/// Returns the published results. `progress` gets 0.0–1.0 where the tool reports it.
pub fn run(op: &Op, srcs: &[PathBuf], cancel: &gio::Cancellable, progress: &dyn Fn(f64)) -> Result<Done, Err> {
    let first = srcs.first().ok_or(Err::Msg("Nothing to convert".into()))?;
    let dest = parent(first);
    let stem = crate::fileops::split_ext(&file_name(first)).0;
    if let Op::To(t) = op {
        if ext_of(first) == *t {
            return Ok(Done::default()); // already in that format (part of a mixed-format batch)
        }
    }
    let work = Work::new(&dest)?;
    let inputs: Vec<PathBuf> = srcs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let ext = s.extension().and_then(|e| e.to_str()).unwrap_or("bin").to_ascii_lowercase();
            let link = work.dir.join(format!("in{i}.{ext}"));
            let abs = fs::canonicalize(s).unwrap_or_else(|_| s.clone());
            std::os::unix::fs::symlink(abs, &link).map(|_| link)
        })
        .collect::<Result<_, _>>()?;
    let src = &inputs[0];
    let run = Runner { cancel, progress };
    let out = |ext: &str| work.dir.join(format!("out.{ext}"));
    match op {
        Op::To(t) => {
            let fam = family(first).ok_or(Err::Msg("Unknown file type".into()))?;
            let made = convert_to(&run, fam, src, first, t, &work.dir)?;
            Ok(Done::of(vec![publish(&made, &dest, &stem, t, "converted", false)?]))
        }
        Op::Compress(level) => {
            let size0 = fs::metadata(first).map(|m| m.len()).unwrap_or(0);
            let (made, ext) = if family(first) == Some(Fam::Pdf) {
                let o = out("pdf");
                compress_pdf(&run, src, &o, *level)?;
                (o, "pdf")
            } else {
                let o = out("mp4");
                compress_video(&run, src, &o, *level)?;
                (o, "mp4")
            };
            let size1 = fs::metadata(&made).map(|m| m.len()).unwrap_or(u64::MAX);
            if size1 >= size0 {
                return msg("already compact — a compressed copy would not be smaller, so none was made");
            }
            Ok(Done::of(vec![publish(&made, &dest, &stem, ext, "compressed", true)?]))
        }
        Op::Shrink(target) => {
            let size0 = fs::metadata(first).map(|m| m.len()).unwrap_or(0);
            if *target == 0 {
                return msg("No target size given");
            }
            if size0 <= *target {
                return msg(format!("already {} — under the {} target", crate::model::hsize(size0), crate::model::hsize(*target)));
            }
            let fam = family(first);
            let (made, size, reached) = match fam {
                Some(Fam::Pdf) => shrink_pdf(&run, src, &work.dir, size0, *target)?,
                Some(Fam::Video) => shrink_video(&run, src, &work.dir, size0, *target)?,
                Some(Fam::Image) if shrinkable_image(&ext_of(first)) => shrink_image(&run, src, &ext_of(first), &work.dir, size0, *target)?,
                _ => return msg("this kind of file can't be compressed to a size"),
            };
            let why = match fam {
                Some(Fam::Pdf) => "as small as Ghostscript can make it (mostly text or vector pages)",
                Some(Fam::Image) => "the smallest it gets at a tenth of its size",
                _ => "the smallest it gets",
            };
            let note = (!reached).then(|| format!("couldn't get under {}; {} is {why}", crate::model::hsize(*target), crate::model::hsize(size)));
            let ext = ext_of(&made);
            Ok(Done { files: vec![publish(&made, &dest, &stem, &ext, "compressed", true)?], note })
        }
        Op::Merge => {
            let o = out("pdf");
            let mut c = Command::new("pdfunite");
            c.args(&inputs).arg(&o);
            run.exec(c, None)?;
            Ok(Done::of(vec![publish(&o, &dest, &stem, "pdf", "merged", true)?]))
        }
        Op::Combine => {
            let o = out("pdf");
            let mut c = Command::new("magick");
            c.args(&inputs).arg(&o);
            run.exec(c, None)?;
            Ok(Done::of(vec![publish(&o, &dest, &stem, "pdf", "combined", true)?]))
        }
        Op::Split => {
            let dir = work.dir.join("pages");
            fs::create_dir(&dir)?;
            let mut c = Command::new("pdfseparate");
            c.arg(src).arg(dir.join("p-%d.pdf"));
            run.exec(c, None)?;
            number_pages(&dir, "p-", &format!("{stem} - page "), "pdf")?;
            Ok(Done::of(vec![publish(&dir, &dest, &stem, "", "pages", true)?]))
        }
        Op::Images(fmt) => {
            let dir = work.dir.join("pages");
            fs::create_dir(&dir)?;
            let pages = pdf_pages(src);
            let mut c = Command::new("pdftoppm");
            c.args(["-r", "150"]);
            if *fmt == "jpg" {
                c.args(["-jpeg", "-jpegopt", "quality=90"]);
            } else {
                c.arg("-png");
            }
            c.arg("-progress").arg(src).arg(dir.join("page"));
            // pdftoppm -progress prints "page total file" per finished page on stderr; poll the folder instead.
            run.exec_watch(c, &dir, pages)?;
            Ok(Done::of(vec![publish(&dir, &dest, &stem, "", "images", true)?]))
        }
    }
}

fn convert_to(run: &Runner, fam: Fam, src: &Path, orig: &Path, t: &str, work: &Path) -> Result<PathBuf, Err> {
    let ext = ext_of(orig);
    let out = work.join(format!("out.{t}"));
    match fam {
        Fam::Markup => {
            if t == "pdf" {
                let mid = work.join("mid.docx");
                pandoc(run, src, orig, &ext, "docx", &mid, work)?;
                return office(run, &mid, "pdf", work);
            }
            pandoc(run, src, orig, &ext, t, &out, work)?;
            Ok(out)
        }
        Fam::Office => match t {
            "html" | "md" | "epub" => {
                let input = if pandoc_reads(&ext).is_some() {
                    src.to_path_buf()
                } else {
                    let d = work.join("mid");
                    fs::create_dir_all(&d)?;
                    office(run, src, "docx", &d)?
                };
                let iext = ext_of(&input);
                pandoc(run, &input, orig, &iext, t, &out, work)?;
                Ok(out)
            }
            _ => office(run, src, t, work),
        },
        Fam::Sheet | Fam::Slides => office(run, src, t, work),
        Fam::Pdf => {
            match t {
                "txt" => {
                    let mut c = Command::new("pdftotext");
                    c.arg("-layout").arg(src).arg(&out);
                    run.exec(c, None)?;
                }
                "html" => {
                    let mut c = Command::new("pdftohtml");
                    c.args(["-s", "-noframes", "-i", "-q"]).arg(src).arg(work.join("out"));
                    run.exec(c, None)?;
                }
                _ => return calibre(run, src, t, work),
            }
            Ok(out)
        }
        Fam::Ebook => calibre(run, src, t, work),
        Fam::Image => {
            let mut c = Command::new("magick");
            let multi = matches!(ext.as_str(), "gif" | "tiff" | "ico" | "webp" | "psd");
            let single_frame = matches!(t, "png" | "jpg" | "bmp" | "ico" | "avif");
            // Only the first frame of an animation / multi-page file for still formats ([0] is magick syntax).
            let mut input = src.as_os_str().to_owned();
            if multi && single_frame {
                input.push("[0]");
            }
            c.arg(input);
            match t {
                "jpg" => {
                    c.args(["-background", "white", "-alpha", "remove", "-alpha", "off", "-quality", "90"]);
                }
                "webp" => {
                    c.args(["-quality", "85"]);
                }
                "ico" => {
                    c.args(["-background", "none", "-resize", "256x256>", "-define", "icon:auto-resize=256,128,64,48,32,16"]);
                }
                _ => {}
            }
            c.arg(&out);
            run.exec(c, None)?;
            Ok(out)
        }
        Fam::Video | Fam::Audio => {
            let mut a: Vec<&str> = vec![];
            match t {
                "mp4" => a.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart"]),
                "webm" => a.extend(["-c:v", "libvpx-vp9", "-crf", "33", "-b:v", "0", "-row-mt", "1", "-deadline", "good", "-cpu-used", "4", "-c:a", "libopus", "-b:a", "128k"]),
                "mkv" => a.extend(["-map", "0:v", "-map", "0:a?", "-c", "copy"]),
                "gif" => a.extend(["-vf", "fps=12,scale='min(720,iw)':-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer", "-loop", "0"]),
                "mp3" => a.extend(["-vn", "-c:a", "libmp3lame", "-q:a", "2"]),
                "m4a" => a.extend(["-vn", "-c:a", "aac", "-b:a", "192k"]),
                "wav" => a.extend(["-vn", "-c:a", "pcm_s16le"]),
                "flac" => a.extend(["-vn", "-c:a", "flac"]),
                "ogg" => a.extend(["-vn", "-c:a", "libvorbis", "-q:a", "5"]),
                "opus" => a.extend(["-vn", "-c:a", "libopus", "-b:a", "128k"]),
                _ => return msg(format!("Can't convert to {t}")),
            }
            ffmpeg(run, src, &a, &out)?;
            Ok(out)
        }
    }
}

fn pandoc(run: &Runner, src: &Path, orig: &Path, ext: &str, t: &str, out: &Path, work: &Path) -> Result<(), Err> {
    let from = pandoc_reads(ext).ok_or(Err::Msg(format!("pandoc can't read .{ext} files")))?;
    let mut c = Command::new("pandoc");
    c.current_dir(work).args(["-f", from]).arg(src).arg("-o").arg(out);
    // Relative images and includes resolve against the source's own folder.
    let mut rp = parent(orig).into_os_string();
    rp.push(":.");
    c.arg("--resource-path").arg(rp);
    match t {
        "md" => {
            c.args(["-t", "gfm"]);
        }
        "txt" => {
            c.args(["-t", "plain"]);
        }
        "html" => {
            c.args(["--standalone", "--embed-resources"]);
        }
        "tex" | "rst" | "org" => {
            c.arg("--standalone");
        }
        _ => {}
    }
    if matches!(t, "md" | "rst" | "org" | "tex") && matches!(ext, "docx" | "odt" | "epub" | "rtf") {
        // Pictures inside a document become files beside the text version.
        let stem = crate::fileops::split_ext(&file_name(orig)).0;
        c.arg(format!("--extract-media={stem} media"));
    }
    run.exec(c, None)
}

/// LibreOffice headless, with its own profile so it neither talks to an open LibreOffice window
/// (which makes --convert-to silently do nothing) nor trips over a second conversion running at once.
fn office(run: &Runner, src: &Path, t: &str, outdir: &Path) -> Result<PathBuf, Err> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one_at_a_time = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let filter = match t {
        "txt" => "txt:Text (encoded):UTF8",
        "csv" => "csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,true",
        "docx" => "docx:MS Word 2007 XML",
        "doc" => "doc:MS Word 97",
        "xlsx" => "xlsx:Calc MS Excel 2007 XML",
        "pptx" => "pptx:Impress MS PowerPoint 2007 XML",
        other => other,
    };
    let profile = crate::model::home().join(".cache/lunar/libreoffice");
    let mut url = String::from("-env:UserInstallation=file://");
    url.push_str(&profile.to_string_lossy().replace('%', "%25").replace(' ', "%20"));
    let od = outdir.join("lo");
    fs::create_dir_all(&od)?;
    let mut c = Command::new("soffice");
    c.arg(url).args(["--headless", "--norestore", "--nologo", "--convert-to", filter, "--outdir"]).arg(&od).arg(src);
    run.exec(c, None)?;
    let made = fs::read_dir(&od)?.flatten().map(|e| e.path()).find(|p| ext_of(p) == t);
    made.ok_or(Err::Msg("LibreOffice couldn't convert this file".into()))
}

fn calibre(run: &Runner, src: &Path, t: &str, work: &Path) -> Result<PathBuf, Err> {
    let real = if t == "md" { "txt" } else { t };
    let out = work.join(format!("out.{real}"));
    let mut c = Command::new("ebook-convert");
    c.arg(src).arg(&out);
    if t == "md" {
        c.arg("--txt-output-formatting=markdown");
    }
    // ebook-convert reports "NN% message" lines.
    run.exec(c, Some(&mut |line: &str| line.split('%').next().and_then(|n| n.trim().parse::<f64>().ok()).map(|n| n / 100.0)))?;
    if t == "md" {
        let md = work.join("out.md");
        fs::rename(&out, &md)?;
        return Ok(md);
    }
    Ok(out)
}

fn compress_pdf(run: &Runner, src: &Path, out: &Path, level: Level) -> Result<(), Err> {
    let preset = match level {
        Level::Strong => "/screen",
        Level::Balanced => "/ebook",
        Level::Light => "/printer",
    };
    let pages = pdf_pages(src).unwrap_or(0) as f64;
    let mut c = Command::new("gs");
    c.args(["-sDEVICE=pdfwrite", "-dCompatibilityLevel=1.5", "-dNOPAUSE", "-dBATCH", "-dSAFER", "-dDetectDuplicateImages=true"])
        .arg(format!("-dPDFSETTINGS={preset}"))
        .arg(format!("-sOutputFile={}", out.display()))
        .arg(src);
    // Ghostscript prints "Page N" as it goes.
    run.exec(c, Some(&mut |line: &str| (pages > 0.0).then(|| line.strip_prefix("Page ")?.trim().parse::<f64>().ok().map(|n| n / pages)).flatten()))
}

/// Quality ladder for size-targeted compression, best first: image resolution (dpi) and JPEG QFactor
/// (lower is better quality). Text and vector graphics are never rasterised, only images shrink.
const LADDER: &[(u32, f64)] = &[
    (300, 0.15), (220, 0.25), (170, 0.35), (150, 0.45), (130, 0.55), (110, 0.66), (96, 0.76),
    (84, 0.9), (72, 1.0), (60, 1.15), (50, 1.3), (40, 1.6), (30, 2.0),
];

/// Binary-search a ladder of settings (index 0 = best quality, later = smaller output) for the
/// best one whose output fits in `target` bytes; `step(i, runner)` produces the output for rung i.
/// Returns the file, its size, and whether it fits; when nothing fits, the smallest result if it
/// still beats the original.
fn search(run: &Runner, rungs: usize, size0: u64, target: u64, mut step: impl FnMut(usize, &Runner) -> Result<PathBuf, Err>) -> Result<(PathBuf, u64, bool), Err> {
    let passes = (rungs as f64 + 1.0).log2().ceil();
    let (mut lo, mut hi) = (0usize, rungs);
    let mut fit: Option<(PathBuf, u64)> = None;
    let mut smallest: Option<(PathBuf, u64)> = None;
    let mut k = 0.0;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let sub = |f: f64| (run.progress)(((k + f) / passes).min(0.99));
        let out = step(mid, &Runner { cancel: run.cancel, progress: &sub })?;
        k += 1.0;
        let size = fs::metadata(&out)?.len();
        if size <= target {
            if let Some((old, _)) = fit.replace((out, size)) {
                let _ = fs::remove_file(old);
            }
            hi = mid;
        } else {
            if smallest.as_ref().is_some_and(|(_, s)| *s <= size) {
                let _ = fs::remove_file(&out);
            } else if let Some((old, _)) = smallest.replace((out, size)) {
                let _ = fs::remove_file(old);
            }
            lo = mid + 1;
        }
    }
    if let Some((p, s)) = fit {
        return Ok((p, s, true));
    }
    match smallest {
        Some((p, s)) if s < size0 => Ok((p, s, false)),
        _ => msg("this file can't be made smaller"),
    }
}

fn shrink_pdf(run: &Runner, src: &Path, work: &Path, size0: u64, target: u64) -> Result<(PathBuf, u64, bool), Err> {
    search(run, LADDER.len(), size0, target, |i, r| {
        let out = work.join(format!("try-{i}.pdf"));
        let (dpi, q) = LADDER[i];
        gs_pass(r, src, &out, dpi, q)?;
        Ok(out)
    })
    .map_err(|e| match e {
        Err::Msg(m) if m.contains("can't be made smaller") => Err::Msg("this PDF can't be made smaller (it's mostly text or vector graphics)".into()),
        e => e,
    })
}

/// Image formats Compress to a Size handles: lossy photos keep their format (quality first, then
/// dimensions); lossless bitmaps become an optimised PNG (compression, 256 colours, then dimensions).
/// Vector, animated-GIF and icon files are left out.
pub fn shrinkable_image(ext: &str) -> bool {
    matches!(ext, "jpg" | "webp" | "avif" | "heic" | "jxl" | "png" | "bmp" | "tiff" | "tga" | "psd")
}

fn shrink_image(run: &Runner, src: &Path, ext: &str, work: &Path, size0: u64, target: u64) -> Result<(PathBuf, u64, bool), Err> {
    let lossy = matches!(ext, "jpg" | "webp" | "avif" | "heic" | "jxl");
    let out_ext = if lossy { ext } else { "png" };
    // (quality, scale %, palette colours)
    let mut rungs: Vec<(Option<u32>, u32, Option<u32>)> = vec![];
    let scales = [85, 72, 60, 50, 40, 33, 25, 20, 15, 10];
    if lossy {
        rungs.extend([92, 85, 78, 70, 62, 55, 48, 40].iter().map(|q| (Some(*q), 100, None)));
        rungs.extend(scales.iter().map(|s| (Some(75), *s, None)));
    } else {
        rungs.push((None, 100, None));
        rungs.push((None, 100, Some(256)));
        rungs.extend(scales.iter().map(|s| (None, *s, Some(256))));
    }
    search(run, rungs.len(), size0, target, |i, r| {
        let (q, scale, colors) = rungs[i];
        let out = work.join(format!("try-{i}.{out_ext}"));
        let mut input = src.as_os_str().to_owned();
        if matches!(ext, "tiff" | "psd") {
            input.push("[0]"); // first page / the flattened image
        }
        let mut c = Command::new("magick");
        // Bake in the EXIF rotation before -strip drops it (along with location and camera data).
        c.arg(input).args(["-auto-orient", "-strip"]);
        if scale < 100 {
            c.args(["-resize", &format!("{scale}%")]);
        }
        if let Some(n) = colors {
            c.args(["-colors", &n.to_string()]);
        }
        if let Some(q) = q {
            c.args(["-quality", &q.to_string()]);
        }
        if out_ext == "png" {
            c.args(["-define", "png:compression-level=9", "-define", "png:compression-filter=5"]);
        }
        c.arg(&out);
        r.exec(c, None)?;
        Ok(out)
    })
}

/// Two-pass H.264 at exactly the bitrate the target allows (size ÷ duration, less audio and container
/// overhead), dropping the resolution when that bitrate is too low to look decent at full size.
fn shrink_video(run: &Runner, src: &Path, work: &Path, _size0: u64, target: u64) -> Result<(PathBuf, u64, bool), Err> {
    let dur = media_duration(src).filter(|d| *d > 0.0).ok_or(Err::Msg("couldn't read the video's length".into()))?;
    let audio = probe(src, &["-select_streams", "a", "-show_entries", "stream=index"]).is_some_and(|s| !s.trim().is_empty());
    let total = target as f64 * 8.0 * 0.96 / dur; // bits per second, 4% for the container
    let abr = if !audio {
        0.0
    } else {
        (total * 0.2).clamp(32_000.0, 128_000.0)
    };
    let min = 80_000.0 + abr;
    if total < min {
        let need = (min * dur / 8.0 / 0.96) as u64;
        return msg(format!("too small for a {} video; it needs at least {}", clock(dur), crate::model::hsize(need)));
    }
    let mut vbr = total - abr;
    let edge = match vbr {
        v if v >= 4_000_000.0 => None,
        v if v >= 2_000_000.0 => Some(1920),
        v if v >= 1_000_000.0 => Some(1280),
        v if v >= 450_000.0 => Some(854),
        _ => Some(640),
    };
    let scale = edge.map(|e| format!("scale='if(gt(iw,ih),min({e},iw),-2)':'if(gt(iw,ih),-2,min({e},ih))'"));
    let log = work.join("x264");
    let out = work.join("out.mp4");
    let enc = |pass: u8, vbr: f64, r: &Runner| -> Result<(), Err> {
        let mut a: Vec<String> = ["-c:v", "libx264", "-preset", "medium", "-pix_fmt", "yuv420p"].iter().map(|s| s.to_string()).collect();
        a.extend(["-b:v".into(), format!("{}", vbr as u64), "-maxrate".into(), format!("{}", (vbr * 1.5) as u64), "-bufsize".into(), format!("{}", (vbr * 2.0) as u64)]);
        a.extend(["-pass".into(), pass.to_string(), "-passlogfile".into(), log.to_string_lossy().into_owned()]);
        if let Some(sc) = &scale {
            a.extend(["-vf".into(), sc.clone()]);
        }
        let a2: Vec<String>;
        if pass == 1 {
            a2 = ["-an", "-f", "null"].iter().map(|s| s.to_string()).collect();
        } else if audio {
            a2 = vec!["-c:a".into(), "aac".into(), "-b:a".into(), format!("{}", abr as u64), "-movflags".into(), "+faststart".into()];
        } else {
            a2 = vec!["-an".into(), "-movflags".into(), "+faststart".into()];
        }
        a.extend(a2);
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        ffmpeg(r, src, &a, if pass == 1 { Path::new("/dev/null") } else { &out })
    };
    let p1 = |f: f64| (run.progress)(f * 0.45);
    enc(1, vbr, &Runner { cancel: run.cancel, progress: &p1 })?;
    // Second pass; x264 lands within a few percent, so overshoots get one or two tighter retries.
    for attempt in 0..3 {
        let base = 0.45 + attempt as f64 * 0.18;
        let p2 = |f: f64| (run.progress)((base + f * (0.55 - attempt as f64 * 0.18).max(0.1)).min(0.99));
        enc(2, vbr, &Runner { cancel: run.cancel, progress: &p2 })?;
        let size = fs::metadata(&out)?.len();
        if size <= target || attempt == 2 {
            return Ok((out, size, size <= target));
        }
        vbr *= target as f64 / size as f64 * 0.96;
        if vbr < 60_000.0 {
            return Ok((out, size, false));
        }
    }
    unreachable!()
}

fn probe(src: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("ffprobe").args(["-v", "error"]).args(args).args(["-of", "csv=p=0"]).arg(src).stdin(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn clock(secs: f64) -> String {
    let s = secs.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn gs_pass(run: &Runner, src: &Path, out: &Path, dpi: u32, q: f64) -> Result<(), Err> {
    let pages = pdf_pages(src).unwrap_or(0) as f64;
    let mono = (dpi * 2).clamp(150, 600);
    let dict = format!("<< /QFactor {q} /Blend 1 /HSamples [2 1 1 2] /VSamples [2 1 1 2] >>");
    let mut c = Command::new("gs");
    c.args(["-sDEVICE=pdfwrite", "-dCompatibilityLevel=1.5", "-dNOPAUSE", "-dBATCH", "-dSAFER", "-dDetectDuplicateImages=true", "-dCompressFonts=true", "-dSubsetFonts=true"])
        .args(["-dDownsampleColorImages=true", "-dDownsampleGrayImages=true", "-dDownsampleMonoImages=true"])
        .args(["-dColorImageDownsampleType=/Bicubic", "-dGrayImageDownsampleType=/Bicubic", "-dMonoImageDownsampleType=/Subsample"])
        .args(["-dColorImageDownsampleThreshold=1.0", "-dGrayImageDownsampleThreshold=1.0", "-dMonoImageDownsampleThreshold=1.0"])
        .args(["-dAutoFilterColorImages=false", "-dAutoFilterGrayImages=false", "-dColorImageFilter=/DCTEncode", "-dGrayImageFilter=/DCTEncode"])
        .arg(format!("-dColorImageResolution={dpi}"))
        .arg(format!("-dGrayImageResolution={dpi}"))
        .arg(format!("-dMonoImageResolution={mono}"))
        .arg(format!("-sOutputFile={}", out.display()))
        .arg("-c")
        .arg(format!("<< /ColorImageDict {dict} /GrayImageDict {dict} >> setdistillerparams"))
        .arg("-f")
        .arg(src);
    run.exec(c, Some(&mut |line: &str| (pages > 0.0).then(|| line.strip_prefix("Page ")?.trim().parse::<f64>().ok().map(|n| n / pages)).flatten()))
}

fn compress_video(run: &Runner, src: &Path, out: &Path, level: Level) -> Result<(), Err> {
    let (crf, edge, abr) = match level {
        Level::Strong => ("30", Some(1280), "96k"),
        Level::Balanced => ("27", Some(1920), "128k"),
        Level::Light => ("24", None, "160k"),
    };
    let mut a: Vec<String> = ["-c:v", "libx264", "-preset", "medium", "-crf", crf, "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", abr, "-movflags", "+faststart"].iter().map(|s| s.to_string()).collect();
    if let Some(e) = edge {
        // Shrink the long edge to `e`, never enlarge, keep the aspect ratio and even dimensions.
        a.push("-vf".into());
        a.push(format!("scale='if(gt(iw,ih),min({e},iw),-2)':'if(gt(iw,ih),-2,min({e},ih))'"));
    }
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    ffmpeg(run, src, &a, out)
}

fn ffmpeg(run: &Runner, src: &Path, args: &[&str], out: &Path) -> Result<(), Err> {
    let dur = media_duration(src);
    let mut c = Command::new("ffmpeg");
    c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"]).arg(src).args(args).args(["-progress", "pipe:1", "-nostats"]).arg(out);
    run.exec(c, Some(&mut |line: &str| {
        let us = line.strip_prefix("out_time_us=")?.trim().parse::<f64>().ok()?;
        dur.filter(|d| *d > 0.0).map(|d| us / 1e6 / d)
    }))
}

fn media_duration(src: &Path) -> Option<f64> {
    let o = Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"]).arg(src).stdin(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

fn pdf_pages(src: &Path) -> Option<usize> {
    let o = Command::new("pdfinfo").arg(src).stdin(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("Pages:")?.trim().parse().ok())
}

/// Rename `<from>N.<ext>` files in `dir` to `<to>N.<ext>`, zero-padded so they sort in page order.
fn number_pages(dir: &Path, from: &str, to: &str, ext: &str) -> Result<(), Err> {
    let mut pages: Vec<(usize, PathBuf)> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().strip_prefix(from)?.strip_suffix(&format!(".{ext}"))?.parse().ok()?;
            Some((n, e.path()))
        })
        .collect();
    pages.sort();
    let width = pages.len().to_string().len();
    for (n, p) in pages {
        fs::rename(&p, dir.join(format!("{to}{n:0width$}.{ext}")))?;
    }
    Ok(())
}

/// Move a finished result from the work folder to `dest`: `stem.ext` when that's free (and no tag is
/// forced), else `stem (tag).ext`, `stem (tag 2).ext`, …; never replacing anything (no-replace rename).
fn publish(made: &Path, dest: &Path, stem: &str, ext: &str, tag: &str, force_tag: bool) -> Result<PathBuf, Err> {
    let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    for n in if force_tag { 1 } else { 0 }..10_000 {
        let name = match n {
            0 => format!("{stem}{dot}"),
            1 => format!("{stem} ({tag}){dot}"),
            n => format!("{stem} ({tag} {n}){dot}"),
        };
        let to = dest.join(name);
        match rename_noreplace(made, &to) {
            Ok(()) => return Ok(to),
            Err(e) if matches!(e.raw_os_error(), Some(libc::EEXIST) | Some(libc::ENOTEMPTY)) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    msg("No free name for the result")
}

/// The private work folder (hidden, beside the source so results move into place with a rename).
/// Removed with everything left in it — partial output from a failed or cancelled run included.
///
/// A Lunar that dies without unwinding (SIGKILL, a crash, power loss) can't run that cleanup, so
/// the folder is named `.lunar-convert-<pid>-<tag>` and listed in `~/.cache/lunar/work` while it
/// exists. The next Lunar removes listed folders whose owner is gone ([`sweep_stale`]), and any
/// conversion also clears such leftovers from the folder it works in.
struct Work {
    dir: PathBuf,
    entry: Option<PathBuf>,
}

const WORK_PREFIX: &str = ".lunar-convert-";

fn work_registry() -> PathBuf {
    crate::model::home().join(".cache/lunar/work")
}

impl Work {
    fn new(dest: &Path) -> Result<Work, Err> {
        Work::create(dest, &work_registry())
    }

    fn create(dest: &Path, registry: &Path) -> Result<Work, Err> {
        use std::hash::{BuildHasher, Hasher};
        sweep_dir(dest, registry);
        for _ in 0..16 {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u32(std::process::id());
            let name = format!("{WORK_PREFIX}{}-{:012x}", std::process::id(), h.finish() & 0xffff_ffff_ffff);
            let dir = dest.join(&name);
            match fs::create_dir(&dir) {
                Ok(()) => {
                    // Best effort: without the entry only the in-folder sweep can find a leftover.
                    let entry = registry.join(&name);
                    let listed = fs::create_dir_all(registry).and_then(|_| fs::write(&entry, dir.as_os_str().as_encoded_bytes())).is_ok();
                    return Ok(Work { dir, entry: listed.then_some(entry) });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        msg("Couldn't create a work folder")
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(e) = &self.entry {
            let _ = fs::remove_file(e);
        }
    }
}

/// The owning pid of a work folder name, `None` for anything that isn't exactly one of ours.
fn work_owner(name: &str) -> Option<i32> {
    let (pid, tag) = name.strip_prefix(WORK_PREFIX)?.split_once('-')?;
    if tag.len() != 12 || !tag.bytes().all(|b| b.is_ascii_hexdigit()) || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    pid.parse().ok().filter(|p| *p > 0)
}

/// Whether the Lunar that made a work folder may still be using it. A pid that now belongs to a
/// different program counts as gone; one we can't inspect counts as alive.
fn owner_alive(pid: i32) -> bool {
    if pid == std::process::id() as i32 {
        return true;
    }
    if unsafe { libc::kill(pid, 0) } != 0 {
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    }
    match (fs::read(format!("/proc/{pid}/comm")), fs::read("/proc/self/comm")) {
        (Ok(theirs), Ok(ours)) => theirs == ours,
        _ => true,
    }
}

/// Remove `dir` if it is a leftover work folder: our name shape, a real directory (never through
/// a symlink), owner gone. True once it no longer exists.
fn remove_stale(dir: &Path) -> bool {
    let Some(pid) = dir.file_name().and_then(|n| n.to_str()).and_then(work_owner) else { return false };
    if owner_alive(pid) {
        return false;
    }
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(dir).is_ok(),
        Ok(_) => false,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Clear leftovers from one folder (cheap: a single listing, done before each conversion there).
fn sweep_dir(dir: &Path, registry: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        if name.to_str().is_some_and(|n| n.starts_with(WORK_PREFIX)) && remove_stale(&e.path()) {
            let _ = fs::remove_file(registry.join(&name));
        }
    }
}

/// Remove every listed work folder whose Lunar is gone. Run once at startup, off the main thread.
pub fn sweep_stale() {
    sweep_registry(&work_registry());
}

fn sweep_registry(registry: &Path) {
    let Ok(rd) = fs::read_dir(registry) else { return };
    for e in rd.flatten() {
        let entry = e.path();
        let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
        if work_owner(&name).is_none() {
            continue; // not ours: leave it alone
        }
        let Ok(bytes) = fs::read(&entry) else { continue };
        // SAFETY: written by Work::create from an OsStr on this same platform.
        let dir = PathBuf::from(unsafe { std::ffi::OsString::from_encoded_bytes_unchecked(bytes) });
        if dir.file_name().and_then(|n| n.to_str()) != Some(name.as_str()) {
            let _ = fs::remove_file(&entry); // a garbled entry names nothing we made
            continue;
        }
        // A folder on a drive that isn't mounted right now keeps its entry for a later start.
        let parent_there = dir.parent().is_some_and(|p| p.is_dir());
        if parent_there && remove_stale(&dir) {
            let _ = fs::remove_file(&entry);
        }
    }
}

struct Runner<'a> {
    cancel: &'a gio::Cancellable,
    progress: &'a dyn Fn(f64),
}

type Parse<'p> = Option<&'p mut dyn FnMut(&str) -> Option<f64>>;

impl Runner<'_> {
    /// Run a tool to completion, feeding its output lines to `parse` for progress. Cancel kills the
    /// tool's whole process group (LibreOffice and Calibre start helpers of their own).
    fn exec(&self, c: Command, parse: Parse) -> Result<(), Err> {
        self.exec_inner(c, parse, None)
    }

    /// Like exec, with progress counted as files appearing in `dir` out of `expect`.
    fn exec_watch(&self, c: Command, dir: &Path, expect: Option<usize>) -> Result<(), Err> {
        self.exec_inner(c, None, expect.filter(|n| *n > 0).map(|n| (dir, n)))
    }

    fn exec_inner(&self, mut c: Command, mut parse: Parse, watch: Option<(&Path, usize)>) -> Result<(), Err> {
        let tool = c.get_program().to_string_lossy().into_owned();
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        // If Lunar dies without cancelling (SIGKILL, a crash), the tool goes with it instead of
        // grinding on unseen. The signal follows the spawning thread, which waits for the tool.
        let lunar = std::process::id() as i32;
        unsafe {
            c.pre_exec(move || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                if libc::getppid() != lunar {
                    libc::_exit(1); // Lunar already gone between fork and here
                }
                Ok(())
            });
        }
        let mut child = c.spawn().map_err(|e| Err::Msg(format!("couldn't start {tool}: {}", crate::fileops::io_msg(&e))))?;
        let (tx, rx) = mpsc::channel::<String>();
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let txo = tx.clone();
        let readers = [
            out.map(|o| std::thread::spawn(move || pump(o, txo, false))),
            err.map(|e| std::thread::spawn(move || pump(e, tx, true))),
        ];
        let mut tail: Vec<String> = vec![];
        let status = loop {
            while let Ok(line) = rx.try_recv() {
                if let Some(l) = line.strip_prefix('\u{1}') {
                    if !l.trim().is_empty() {
                        tail.push(l.trim().to_string());
                        if tail.len() > 6 {
                            tail.remove(0);
                        }
                    }
                }
                let l = line.trim_start_matches('\u{1}');
                if let Some(f) = parse.as_mut().and_then(|p| p(l)) {
                    (self.progress)(f.clamp(0.0, 1.0));
                }
            }
            if let Some((dir, n)) = watch {
                let have = fs::read_dir(dir).map(|r| r.count()).unwrap_or(0);
                (self.progress)((have as f64 / n as f64).clamp(0.0, 1.0));
            }
            if self.cancel.is_cancelled() {
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                return Err(Err::Cancelled);
            }
            match child.try_wait()? {
                Some(s) => break s,
                None => std::thread::sleep(Duration::from_millis(60)),
            }
        };
        for r in readers.into_iter().flatten() {
            let _ = r.join();
        }
        while let Ok(line) = rx.try_recv() {
            if let Some(l) = line.strip_prefix('\u{1}') {
                if !l.trim().is_empty() {
                    tail.push(l.trim().to_string());
                }
            }
        }
        if status.success() {
            return Ok(());
        }
        let why = tail.iter().rev().find(|l| !l.starts_with("Traceback") && l.len() > 3).cloned().unwrap_or_else(|| format!("exit status {}", status.code().unwrap_or(-1)));
        let why: String = why.chars().take(160).collect();
        msg(format!("{tool}: {why}"))
    }
}

/// Forward a tool's output as lines (stderr lines marked with \u{1}). Splits on \r too, since
/// progress meters rewrite one line.
fn pump(mut r: impl Read, tx: mpsc::Sender<String>, is_err: bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let send = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).into_owned();
        let _ = tx.send(if is_err { format!("\u{1}{s}") } else { s });
    };
    loop {
        match r.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\n' || b == b'\r' {
                        send(&buf);
                        buf.clear();
                    } else if buf.len() < 4096 {
                        buf.push(b);
                    }
                }
            }
        }
    }
    if !buf.is_empty() {
        send(&buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let d = std::env::temp_dir().join(format!("lunar-conv-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn p(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(&self.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn labels(rows: &[Row]) -> Vec<String> {
        rows.iter().flatten().map(|(l, _)| l.clone()).collect()
    }

    fn go(op: &Op, srcs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
        let c = gio::Cancellable::new();
        run(op, srcs, &c, &|_| {}).map(|d| d.files).map_err(|e| match e {
            Err::Cancelled => "cancelled".into(),
            Err::Msg(m) => m,
        })
    }

    #[test]
    fn families_and_targets() {
        assert_eq!(family(Path::new("a.JPEG")), Some(Fam::Image));
        assert_eq!(family(Path::new("notes.md")), Some(Fam::Markup));
        assert_eq!(family(Path::new("x.unknown")), None);
        let all = |_: &str| true;
        let m = menus_with(&[PathBuf::from("/x/a.md")], &all);
        let l = labels(&m.convert);
        assert!(l.contains(&"PDF".to_string()) && l.contains(&"Word (.docx)".to_string()) && l.contains(&"PowerPoint (.pptx)".to_string()));
        assert!(!l.contains(&"Markdown (.md)".to_string()), "a file isn't offered its own format");
        // Missing tools hide what needs them.
        let no_office = |t: &str| t != "soffice";
        let l = labels(&menus_with(&[PathBuf::from("/x/a.md")], &no_office).convert);
        assert!(!l.contains(&"PDF".to_string()) && l.contains(&"Word (.docx)".to_string()));
    }

    /// A pid that just exited (so nothing owns it for the length of a test).
    fn dead_pid() -> i32 {
        let mut c = Command::new("true").spawn().unwrap();
        let pid = c.id() as i32;
        c.wait().unwrap();
        pid
    }

    #[test]
    fn leftover_work_folders_are_swept() {
        let t = Tmp::new();
        let (reg, d) = (t.p("reg"), t.p("d"));
        fs::create_dir_all(&reg).unwrap();
        fs::create_dir_all(&d).unwrap();
        fs::write(t.p("keep.txt"), "original").unwrap();
        let dead = dead_pid();
        let me = std::process::id();
        let listed = |name: &str, dir: &Path| fs::write(reg.join(name), dir.as_os_str().as_encoded_bytes()).unwrap();

        // Left by a Lunar that was killed: partial output plus a symlink to the source.
        let stale = d.join(format!(".lunar-convert-{dead}-0123456789ab"));
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("out.pdf"), "partial").unwrap();
        std::os::unix::fs::symlink(t.p("keep.txt"), stale.join("in0.txt")).unwrap();
        listed(&file_name(&stale), &stale);
        // In use by a running Lunar (this process).
        let live = d.join(format!(".lunar-convert-{me}-aaaaaaaaaaaa"));
        fs::create_dir(&live).unwrap();
        listed(&file_name(&live), &live);
        // Look-alikes that aren't ours, and a stale name that is a file, not a folder.
        fs::create_dir(d.join(".lunar-convert-notes")).unwrap();
        fs::write(d.join(format!(".lunar-convert-{dead}-bbbbbbbbbbbb")), "a file").unwrap();
        // On a drive that isn't mounted now.
        let away = PathBuf::from(format!("/nonexistent-lunar-drive/.lunar-convert-{dead}-cccccccccccc"));
        listed(&file_name(&away), &away);

        sweep_registry(&reg);
        assert!(!stale.exists(), "the dead Lunar's folder is removed");
        assert_eq!(fs::read_to_string(t.p("keep.txt")).unwrap(), "original", "the source behind the symlink is untouched");
        assert!(live.is_dir(), "a running Lunar's folder stays");
        assert!(d.join(".lunar-convert-notes").is_dir() && d.join(format!(".lunar-convert-{dead}-bbbbbbbbbbbb")).is_file());
        let mut entries: Vec<String> = fs::read_dir(&reg).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        entries.sort();
        let mut want = vec![file_name(&away), file_name(&live)];
        want.sort();
        assert_eq!(entries, want, "only the removed folder's entry goes");

        // Unlisted leftovers are cleared by the next conversion in the same folder, and a work
        // folder lists itself while it exists.
        let unlisted = d.join(format!(".lunar-convert-{dead}-dddddddddddd"));
        fs::create_dir(&unlisted).unwrap();
        let w = Work::create(&d, &reg).unwrap();
        assert!(!unlisted.exists());
        let entry = reg.join(file_name(&w.dir));
        assert_eq!(fs::read(&entry).unwrap(), w.dir.as_os_str().as_encoded_bytes());
        let dir = w.dir.clone();
        drop(w);
        assert!(!dir.exists() && !entry.exists());
    }

    #[test]
    fn tools_die_with_lunar() {
        // A stand-in for Lunar: a child that starts a tool through Runner's spawn path, then is
        // SIGKILLed. Run as this test binary re-entered with an env flag.
        if let Ok(pidfile) = std::env::var("LUNAR_TEST_TOOL_PIDFILE") {
            let c = gio::Cancellable::new();
            let run = Runner { cancel: &c, progress: &|_| {} };
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(format!("echo $$ > '{pidfile}'; exec sleep 30"));
            let _ = run.exec(cmd, None);
            std::process::exit(0);
        }
        let t = Tmp::new();
        let pidfile = t.p("tool.pid");
        let mut lunar = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "convert::tests::tools_die_with_lunar", "--nocapture"])
            .env("LUNAR_TEST_TOOL_PIDFILE", &pidfile)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let tool: i32 = (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse().ok())
            })
            .expect("tool started");
        lunar.kill().unwrap(); // SIGKILL: no cleanup code runs
        lunar.wait().unwrap();
        let gone = (0..60).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            unsafe { libc::kill(tool, 0) != 0 }
        });
        if !gone {
            unsafe { libc::kill(tool, libc::SIGKILL) };
        }
        assert!(gone, "the tool outlived Lunar");
    }

    #[test]
    fn selections() {
        let all = |_: &str| true;
        // Mixed families: nothing in common.
        assert!(menus_with(&[PathBuf::from("/x/a.png"), PathBuf::from("/x/b.mp3")], &all).convert.is_empty());
        // Same family, different formats: JPEG is offered (the .jpg one is skipped when run).
        let m = menus_with(&[PathBuf::from("/x/a.png"), PathBuf::from("/x/b.jpg")], &all);
        assert!(labels(&m.convert).contains(&"JPEG".to_string()));
        assert_eq!(m.tools.as_ref().map(|t| t.0), Some("Image Tools"));
        // PDFs: merge only with two or more.
        let one = menus_with(&[PathBuf::from("/x/a.pdf")], &all);
        assert!(!labels(&one.tools.unwrap().1).iter().any(|l| l.starts_with("Merge")));
        let two = menus_with(&[PathBuf::from("/x/a.pdf"), PathBuf::from("/x/b.pdf")], &all);
        assert!(labels(&two.tools.unwrap().1).iter().any(|l| l.starts_with("Merge 2")));
    }

    #[test]
    fn publish_never_replaces() {
        let t = Tmp::new();
        fs::write(t.p("a.txt"), "original").unwrap();
        fs::write(t.p("a (converted).txt"), "earlier").unwrap();
        let w = t.p("w");
        fs::create_dir(&w).unwrap();
        fs::write(w.join("out.txt"), "new").unwrap();
        let got = publish(&w.join("out.txt"), &t.0, "a", "txt", "converted", false).unwrap();
        assert_eq!(got, t.p("a (converted 2).txt"));
        assert_eq!(fs::read_to_string(t.p("a.txt")).unwrap(), "original");
        assert_eq!(fs::read_to_string(t.p("a (converted).txt")).unwrap(), "earlier");
    }

    #[test]
    fn markdown_to_html_with_pandoc() {
        if !has("pandoc") {
            return;
        }
        let t = Tmp::new();
        let src = t.p("-odd [name] %s.md");
        fs::write(&src, "# Hello\n\nSome *text*.\n").unwrap();
        let out = go(&Op::To("html"), std::slice::from_ref(&src)).unwrap();
        assert_eq!(out, vec![t.p("-odd [name] %s.html")]);
        let html = fs::read_to_string(&out[0]).unwrap();
        assert!(html.contains("<h1") && html.contains("<em>text</em>"));
        assert_eq!(t.names().len(), 2, "work folder cleaned up: {:?}", t.names());
    }

    #[test]
    fn images_convert_and_combine() {
        if !has("magick") {
            return;
        }
        let t = Tmp::new();
        for (n, col) in [("a.png", "red"), ("b.png", "blue")] {
            let ok = Command::new("magick").args(["-size", "40x30", &format!("xc:{col}")]).arg(t.p(n)).status().unwrap().success();
            assert!(ok);
        }
        let out = go(&Op::To("jpg"), &[t.p("a.png")]).unwrap();
        assert_eq!(out, vec![t.p("a.jpg")]);
        assert_eq!(&fs::read(&out[0]).unwrap()[..2], &[0xFF, 0xD8]);
        // Converting again doesn't touch the first result.
        let again = go(&Op::To("jpg"), &[t.p("a.png")]).unwrap();
        assert_eq!(again, vec![t.p("a (converted).jpg")]);
        let pdf = go(&Op::Combine, &[t.p("a.png"), t.p("b.png")]).unwrap();
        assert_eq!(pdf, vec![t.p("a (combined).pdf")]);
        if has("pdfinfo") {
            assert_eq!(pdf_pages(&pdf[0]), Some(2));
        }
    }

    #[test]
    fn pdf_merge_split_compress() {
        if !(has("magick") && has("gs") && has("pdfunite") && has("pdfseparate") && has("pdfinfo")) {
            return;
        }
        let t = Tmp::new();
        for n in ["a", "b"] {
            let ok = Command::new("magick").args(["-size", "300x300", "plasma:", "-size", "300x300", "plasma:"]).arg(t.p(&format!("{n}.pdf"))).status().unwrap().success();
            assert!(ok);
        }
        let merged = go(&Op::Merge, &[t.p("a.pdf"), t.p("b.pdf")]).unwrap();
        assert_eq!(merged, vec![t.p("a (merged).pdf")]);
        assert_eq!(pdf_pages(&merged[0]), Some(4));
        let split = go(&Op::Split, &[merged[0].clone()]).unwrap();
        let dir = &split[0];
        assert_eq!(dir, &t.p("a (merged) (pages)"));
        let mut pages: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        pages.sort();
        assert_eq!(pages, ["a (merged) - page 1.pdf", "a (merged) - page 2.pdf", "a (merged) - page 3.pdf", "a (merged) - page 4.pdf"]);
        // Compressing either yields a smaller copy or says it can't; it never touches the source.
        let before = fs::read(t.p("a.pdf")).unwrap();
        match go(&Op::Compress(Level::Strong), &[t.p("a.pdf")]) {
            Ok(v) => assert!(fs::metadata(&v[0]).unwrap().len() < before.len() as u64),
            Err(m) => assert!(m.contains("already compact"), "{m}"),
        }
        assert_eq!(fs::read(t.p("a.pdf")).unwrap(), before);
    }

    #[test]
    fn audio_with_ffmpeg_and_cancel() {
        if !(has("ffmpeg") && has("ffprobe")) {
            return;
        }
        let t = Tmp::new();
        let ok = Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2"]).arg(t.p("tone.wav")).status().unwrap().success();
        assert!(ok);
        let seen = std::cell::Cell::new(0.0f64);
        let c = gio::Cancellable::new();
        let out = run(&Op::To("mp3"), &[t.p("tone.wav")], &c, &|f| seen.set(seen.get().max(f))).ok().unwrap().files;
        assert_eq!(out, vec![t.p("tone.mp3")]);
        assert!(media_duration(&out[0]).unwrap() > 1.5);
        // A cancelled run leaves nothing behind.
        let c = gio::Cancellable::new();
        c.cancel();
        assert!(matches!(run(&Op::To("flac"), &[t.p("tone.wav")], &c, &|_| {}), Err(Err::Cancelled)));
        assert_eq!(t.names(), ["tone.mp3", "tone.wav"]);
    }

    #[test]
    fn pdf_shrinks_to_a_target_size() {
        if !(has("magick") && has("gs") && has("pdfinfo")) {
            return;
        }
        let t = Tmp::new();
        // Two pages of noisy photos stored losslessly: big, and very compressible as JPEG.
        let ok = Command::new("magick")
            .args(["-size", "1200x900", "plasma:", "-size", "1200x900", "plasma:fractal", "-density", "150", "-compress", "Zip"])
            .arg(t.p("big.pdf"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let size0 = fs::metadata(t.p("big.pdf")).unwrap().len();
        let target = size0 / 3;
        let c = gio::Cancellable::new();
        let last = std::cell::Cell::new(0.0f64);
        let done = run(&Op::Shrink(target), &[t.p("big.pdf")], &c, &|f| {
            assert!(f + 1e-9 >= 0.0 && f <= 1.0);
            last.set(f);
        })
        .ok()
        .unwrap();
        assert_eq!(done.files, vec![t.p("big (compressed).pdf")]);
        assert!(done.note.is_none());
        let size1 = fs::metadata(&done.files[0]).unwrap().len();
        assert!(size1 <= target, "{size1} > {target}");
        assert_eq!(pdf_pages(&done.files[0]), Some(2));
        assert_eq!(fs::metadata(t.p("big.pdf")).unwrap().len(), size0, "original untouched");
        // A target below what's possible: the smallest version, with a note saying so.
        let done = run(&Op::Shrink(2_000), &[t.p("big.pdf")], &c, &|_| {}).ok().unwrap();
        assert!(done.note.is_some());
        assert_eq!(done.files, vec![t.p("big (compressed 2).pdf")]);
        // Already under the target: nothing made.
        assert!(go(&Op::Shrink(size0 * 2), &[t.p("big.pdf")]).unwrap_err().contains("already"));
        assert_eq!(t.names(), ["big (compressed 2).pdf", "big (compressed).pdf", "big.pdf"]);
    }

    #[test]
    fn images_shrink_to_a_target_size() {
        if !has("magick") {
            return;
        }
        let t = Tmp::new();
        let mk = |name: &str, extra: &[&str]| {
            let ok = Command::new("magick").args(["-size", "1600x1200", "plasma:"]).args(extra).arg(t.p(name)).status().unwrap().success();
            assert!(ok);
            fs::metadata(t.p(name)).unwrap().len()
        };
        // A photo: stays JPEG, just smaller.
        let j0 = mk("photo.jpg", &["-quality", "98"]);
        let d = run(&Op::Shrink(j0 / 4), &[t.p("photo.jpg")], &gio::Cancellable::new(), &|_| {}).ok().unwrap();
        assert_eq!(d.files, vec![t.p("photo (compressed).jpg")]);
        assert!(fs::metadata(&d.files[0]).unwrap().len() <= j0 / 4 && d.note.is_none());
        // A big lossless PNG: stays PNG.
        let p0 = mk("shot.png", &[]);
        let d = run(&Op::Shrink(p0 / 3), &[t.p("shot.png")], &gio::Cancellable::new(), &|_| {}).ok().unwrap();
        assert_eq!(d.files, vec![t.p("shot (compressed).png")]);
        assert!(fs::metadata(&d.files[0]).unwrap().len() <= p0 / 3);
        assert!(go(&Op::Shrink(p0 * 2), &[t.p("shot.png")]).unwrap_err().contains("already"));
        let all = |_: &str| true;
        let m = menus_with(&[t.p("photo.jpg")], &all);
        assert!(labels(&m.tools.unwrap().1).contains(&"Compress to a Size…".to_string()));
    }

    #[test]
    fn video_shrinks_to_a_target_size() {
        if !(has("ffmpeg") && has("ffprobe")) {
            return;
        }
        let t = Tmp::new();
        // 6 s of noisy 720p video with a tone: large at high quality.
        let ok = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=6", "-f", "lavfi", "-i", "sine=frequency=330:duration=6"])
            .args(["-vf", "noise=alls=40:allf=t", "-c:v", "libx264", "-crf", "12", "-preset", "ultrafast", "-c:a", "aac", "-shortest"])
            .arg(t.p("clip.mp4"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let size0 = fs::metadata(t.p("clip.mp4")).unwrap().len();
        let target = size0 / 5;
        let d = run(&Op::Shrink(target), &[t.p("clip.mp4")], &gio::Cancellable::new(), &|_| {}).ok().unwrap();
        assert_eq!(d.files, vec![t.p("clip (compressed).mp4")]);
        let size1 = fs::metadata(&d.files[0]).unwrap().len();
        assert!(size1 <= target, "{size1} > {target}");
        assert!((media_duration(&d.files[0]).unwrap() - 6.0).abs() < 0.3);
        // Asking for less than any watchable video: refused with the minimum.
        let e = go(&Op::Shrink(5_000), &[t.p("clip.mp4")]).unwrap_err();
        assert!(e.contains("needs at least"), "{e}");
        assert_eq!(t.names(), ["clip (compressed).mp4", "clip.mp4"]);
    }

    /// Try a real file: LUNAR_SHRINK_FILE=/path/copy LUNAR_SHRINK_MB=25 cargo test --release -- --ignored --nocapture shrink_real_file
    #[test]
    #[ignore]
    fn shrink_real_file() {
        let (Ok(p), Ok(mb)) = (std::env::var("LUNAR_SHRINK_FILE"), std::env::var("LUNAR_SHRINK_MB")) else { return };
        let target = (mb.parse::<f64>().unwrap() * 1024.0 * 1024.0) as u64;
        let t0 = std::time::Instant::now();
        let c = gio::Cancellable::new();
        let d = run(&Op::Shrink(target), &[PathBuf::from(&p)], &c, &|_| {}).ok().unwrap();
        let out = &d.files[0];
        println!("{} → {} in {:.1}s, note: {:?}", crate::model::hsize(fs::metadata(&p).unwrap().len()), crate::model::hsize(fs::metadata(out).unwrap().len()), t0.elapsed().as_secs_f64(), d.note);
        println!("pages {:?} → {:?}, result {}", pdf_pages(Path::new(&p)), pdf_pages(out), out.display());
    }

    /// Slow (starts LibreOffice and Calibre): cargo test --release -- --ignored office_and_calibre
    #[test]
    #[ignore]
    fn office_and_calibre() {
        if !(has("pandoc") && has("soffice") && has("ebook-convert")) {
            return;
        }
        let t = Tmp::new();
        fs::write(t.p("notes.md"), "# Title\n\nA paragraph with **bold**.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n").unwrap();
        let pdf = go(&Op::To("pdf"), &[t.p("notes.md")]).unwrap();
        assert_eq!(pdf, vec![t.p("notes.pdf")]);
        assert_eq!(&fs::read(&pdf[0]).unwrap()[..4], b"%PDF");
        let docx = go(&Op::To("docx"), &[t.p("notes.md")]).unwrap();
        let pdf2 = go(&Op::To("pdf"), &docx).unwrap();
        assert_eq!(pdf2, vec![t.p("notes (converted).pdf")]);
        fs::write(t.p("sheet.csv"), "name,qty\nä,1\nb,2\n").unwrap();
        let x = go(&Op::To("xlsx"), &[t.p("sheet.csv")]).unwrap();
        let back = go(&Op::To("csv"), &x).unwrap();
        assert_eq!(fs::read_to_string(&back[0]).unwrap().trim(), "name,qty\nä,1\nb,2");
        let w = go(&Op::To("docx"), &pdf).unwrap();
        assert!(fs::metadata(&w[0]).unwrap().len() > 1000, "PDF → Word produced a document");
        let epub = go(&Op::To("epub"), &[t.p("notes.md")]).unwrap();
        let kindle = go(&Op::To("azw3"), &epub).unwrap();
        assert_eq!(kindle, vec![t.p("notes.azw3")]);
        assert!(!t.names().iter().any(|n| n.starts_with(".lunar-convert")), "{:?}", t.names());
    }
}
