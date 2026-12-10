//! The chat font: the built-in default, or any Google Fonts family the user names in
//! Settings. A family is downloaded the first time it is picked and cached in
//! `<data>/fonts/<name>/`. Nothing is contacted unless a font is picked.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use iced::Font;
use iced::advanced::text::{self, Paragraph as _};
use iced::font::{Style, Weight};

use crate::store;

/// Where fonts are browsed.
pub const SITE: &str = "https://fonts.google.com";

/// Where fonts come from: the stylesheet service, and the only place files may be.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub css: &'a str,
    pub files: &'a str,
}

pub const GOOGLE: Source<'static> = Source {
    css: "https://fonts.googleapis.com/css2",
    files: "https://fonts.gstatic.com/",
};

/// No family's single face comes near this.
const MAX_BYTES: usize = 20 * 1024 * 1024;

/// The faces asked for: cache file name, and what follows the family in the request.
const FACES: [(&str, &str); 4] = [
    ("400.ttf", ""),
    ("700.ttf", ":wght@700"),
    ("400i.ttf", ":ital@1"),
    ("700i.ttf", ":ital,wght@1,700"),
];

/// A downloaded family.
#[derive(Debug, Clone)]
pub struct Family {
    /// The name the font files carry.
    pub name: String,
    /// The files to load: regular first.
    pub faces: Vec<Vec<u8>>,
    pub bold: bool,
    pub italic: bool,
    pub bold_italic: bool,
}

impl Family {
    /// How to draw with this family once its files are loaded.
    pub fn chat_font(&self) -> ChatFont {
        ChatFont {
            name: intern(&self.name),
            bold: self.bold,
            italic: self.italic,
            bold_italic: self.bold_italic,
        }
    }
}

/// A loaded family and the styles it has. Asking the text engine for a style a family
/// lacks makes it use some other font, so those are drawn upright or regular instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatFont {
    pub name: &'static str,
    bold: bool,
    italic: bool,
    bold_italic: bool,
}

thread_local! {
    // Set and read on the UI thread, which does all the drawing.
    static CURRENT: Cell<Option<ChatFont>> = const { Cell::new(None) };
}

pub fn current() -> Option<ChatFont> {
    CURRENT.get()
}

pub fn set(font: Option<ChatFont>) {
    CURRENT.set(font);
}

/// `wanted` (the default family, in some weight and style) in the chat font.
pub fn chat(wanted: Font) -> Font {
    let Some(font) = current() else {
        return wanted;
    };
    let mut bold = !matches!(
        wanted.weight,
        Weight::Thin | Weight::ExtraLight | Weight::Light | Weight::Normal | Weight::Medium
    );
    let mut italic = wanted.style == Style::Italic;
    if bold && italic && !font.bold_italic {
        italic = false;
    }
    bold &= if italic { font.bold_italic } else { font.bold };
    italic &= bold || font.italic;
    Font {
        weight: if bold { Weight::Bold } else { Weight::Normal },
        style: if italic { Style::Italic } else { Style::Normal },
        ..Font::with_name(font.name)
    }
}

/// How wide `content` is on one line.
pub fn width(content: &str, size: f32, font: Font) -> f32 {
    <iced::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content,
        bounds: iced::Size::INFINITE,
        size: size.into(),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

/// Font names live as long as the program, as `Font` requires; each is kept once.
fn intern(name: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = names.iter().find(|n| **n == name) {
        return known;
    }
    let kept: &'static str = Box::leak(name.to_string().into_boxed_str());
    names.push(kept);
    kept
}

/// A typed name, tidied. Google's family names are letters, digits and spaces; anything
/// else is refused, as the name goes into a web address and a folder name.
pub fn clean(typed: &str) -> Option<String> {
    let name = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ');
    (!name.is_empty() && name.len() <= 60 && plain).then_some(name)
}

fn cache_dir(name: &str) -> PathBuf {
    store::data_dir()
        .join("fonts")
        .join(name.to_lowercase().replace(' ', "_"))
}

/// The family called `name`, from the cache or downloaded into it.
pub async fn load(
    http: &reqwest::Client,
    source: Source<'_>,
    name: &str,
) -> Result<Family, String> {
    let name = clean(name).ok_or("Font names are letters, numbers and spaces.")?;
    let dir = cache_dir(&name);
    if let Some(family) = cached(&dir) {
        return Ok(family);
    }
    let mut found: [Option<Vec<u8>>; 4] = Default::default();
    let mut family = String::new();
    for (index, (_, variant)) in FACES.iter().enumerate() {
        match face(http, source, &name, variant).await {
            Ok(Some((called, bytes))) => {
                family = called;
                found[index] = Some(bytes);
            }
            Ok(None) if index == 0 => {
                return Err(format!(
                    "Google Fonts has no font called \"{name}\". Type it as {} shows it.",
                    SITE.trim_start_matches("https://")
                ));
            }
            // This family has no such style.
            Ok(None) => {}
            Err(err) => return Err(err),
        }
    }
    if let Err(err) = save(&dir, &family, &found) {
        log::warn!("could not cache the font in {}: {err}", dir.display());
    }
    log::info!("downloaded font {family}");
    Ok(assemble(family, found))
}

fn assemble(name: String, found: [Option<Vec<u8>>; 4]) -> Family {
    let [_, bold, italic, bold_italic] = [0, 1, 2, 3].map(|i: usize| found[i].is_some());
    Family {
        name,
        faces: found.into_iter().flatten().collect(),
        bold,
        italic,
        bold_italic,
    }
}

fn cached(dir: &std::path::Path) -> Option<Family> {
    let name = fs::read_to_string(dir.join("family.txt")).ok()?;
    let found = FACES.map(|(file, _)| fs::read(dir.join(file)).ok().filter(|b| is_font(b)));
    found[0].as_ref()?;
    Some(assemble(name, found))
}

/// Writes the name last, so a half-written folder is downloaded again.
fn save(dir: &std::path::Path, name: &str, found: &[Option<Vec<u8>>; 4]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    for ((file, _), bytes) in FACES.iter().zip(found) {
        if let Some(bytes) = bytes {
            fs::write(dir.join(file), bytes)?;
        }
    }
    fs::write(dir.join("family.txt"), name)
}

/// One face: its family name and file, or `None` if there is no such face.
async fn face(
    http: &reqwest::Client,
    source: Source<'_>,
    name: &str,
    variant: &str,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let url = format!("{}?family={}{variant}", source.css, name.replace(' ', "+"));
    // Not a browser, so Google answers with TrueType files.
    let Some(css) = get(http, &url).await? else {
        return Ok(None);
    };
    let css = String::from_utf8_lossy(&css);
    let (family, file) = read_css(&css).ok_or("Google Fonts sent something unexpected.")?;
    if !file.starts_with(source.files) {
        return Err("Google Fonts pointed somewhere unexpected.".into());
    }
    let bytes = get(http, file)
        .await?
        .filter(|b| is_font(b))
        .ok_or("The font file couldn't be read.")?;
    Ok(Some((family.to_string(), bytes)))
}

/// The family name and file address of the first face in a stylesheet.
fn read_css(css: &str) -> Option<(&str, &str)> {
    let family = css.split_once("font-family: '")?.1.split_once('\'')?.0;
    let file = css.split_once("url(")?.1.split_once(')')?.0;
    Some((family, file))
}

fn is_font(bytes: &[u8]) -> bool {
    [&[0, 1, 0, 0][..], b"OTTO", b"true"]
        .iter()
        .any(|magic| bytes.starts_with(magic))
}

/// The body, or `None` when the server says there is no such thing.
async fn get(http: &reqwest::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let unreachable = |_| "Couldn't reach Google Fonts.".to_string();
    let response = http.get(url).send().await.map_err(unreachable)?;
    if response.status().is_client_error() {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!("Google Fonts answered {}.", response.status()));
    }
    match crate::http::read_capped(response, MAX_BYTES).await {
        Ok(body) => Ok(Some(body)),
        Err(crate::http::BodyError::TooLarge) => Err("The font file is too large.".into()),
        Err(crate::http::BodyError::Interrupted(_)) => Err("Couldn't reach Google Fonts.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A stand-in for Google Fonts with one family, "Test Mono", in regular and bold.
    async fn stand_in() -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let (log, root) = (asked.clone(), base.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 2048];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(path.clone());
                let css = |file: &str| {
                    format!("@font-face {{ font-family: 'Test Mono'; src: url({root}/f/{file}) }}")
                        .into_bytes()
                };
                let (status, body) = match path.as_str() {
                    "/css?family=Test+Mono" => (200, css("r")),
                    "/css?family=Test+Mono:wght@700" => (200, css("b")),
                    "/css?family=Elsewhere" => (
                        200,
                        b"font-family: 'E'; url(http://example.invalid/x.ttf)".to_vec(),
                    ),
                    "/f/r" | "/f/b" => (200, vec![0, 1, 0, 0, 9]),
                    _ => (400, Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (base, asked)
    }

    #[tokio::test]
    async fn a_family_is_downloaded_once_with_the_styles_it_has() {
        let (base, asked) = stand_in().await;
        let (css, files) = (format!("{base}/css"), format!("{base}/f/"));
        let source = Source {
            css: &css,
            files: &files,
        };
        let http = reqwest::Client::new();
        // Tests share the data folder; only this one uses this family.
        let _ = fs::remove_dir_all(cache_dir("Test Mono"));

        let family = load(&http, source, "  Test   Mono ").await.unwrap();
        assert_eq!(family.name, "Test Mono");
        assert_eq!(family.faces.len(), 2);
        assert!(family.bold && !family.italic && !family.bold_italic);

        let requests = asked.lock().unwrap().len();
        let again = load(&http, source, "test mono").await.unwrap();
        assert_eq!((again.name.as_str(), again.faces.len()), ("Test Mono", 2));
        assert_eq!(asked.lock().unwrap().len(), requests, "from the cache");

        let missing = load(&http, source, "No Such").await.unwrap_err();
        assert!(missing.contains("no font called \"No Such\""), "{missing}");
        let elsewhere = load(&http, source, "Elsewhere").await.unwrap_err();
        assert!(elsewhere.contains("unexpected"), "{elsewhere}");
        let _ = fs::remove_dir_all(cache_dir("Test Mono"));
    }

    #[test]
    fn only_plain_names_are_accepted() {
        assert_eq!(clean(" Fira  Code ").as_deref(), Some("Fira Code"));
        for bad in ["", "  ", "../up", "a/b", "A&family=B", "x:wght@1"] {
            assert_eq!(clean(bad), None, "{bad}");
        }
    }

    #[test]
    fn missing_styles_are_not_asked_for() {
        let family = |bold, italic, bold_italic| Family {
            name: "T".into(),
            faces: Vec::new(),
            bold,
            italic,
            bold_italic,
        };
        let wanted = Font {
            weight: Weight::Semibold,
            style: Style::Italic,
            ..Font::DEFAULT
        };
        let drawn = |f: Family| {
            set(Some(f.chat_font()));
            let font = chat(wanted);
            (font.weight, font.style)
        };
        assert_eq!(
            drawn(family(true, true, true)),
            (Weight::Bold, Style::Italic)
        );
        assert_eq!(
            drawn(family(true, true, false)),
            (Weight::Bold, Style::Normal)
        );
        assert_eq!(
            drawn(family(false, true, false)),
            (Weight::Normal, Style::Normal)
        );
        assert_eq!(
            drawn(family(false, false, false)),
            (Weight::Normal, Style::Normal)
        );
        set(None);
        assert_eq!(chat(wanted), wanted);
    }
}
