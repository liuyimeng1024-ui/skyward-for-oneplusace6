//! A page of the web, read as text and pictures.
//!
//! A recovery has no browser engine and no framework to put one on, so what
//! this shows is what a page is made of rather than how it was styled: its
//! title, its words in the order they come, its pictures scaled to the width
//! a page gives them, and the links it holds. That is enough to read a
//! release note, follow a download page, or look at what a page is showing.
//!
//! The fetching happens on a thread of its own, so that a page slow to
//! answer does not hold the screen.

use anyhow::{Context, Result};
use skyward_net::http::Servers;
use skyward_sys::worker::{self, Teller};
use std::os::fd::RawFd;

/// The widest a picture is kept, in pixels: a page gives it the width of the
/// screen, and a picture kept wider costs memory the pages need.
const IMAGE_WIDTH: u32 = 720;
/// How many pictures one page shows. A page with more is read for its words
/// and its first few pictures.
const IMAGES: usize = 6;
/// What one picture may weigh before it is not fetched.
const IMAGE_BYTES: usize = 4 << 20;

/// What a page is made of, in the order it comes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Text(String),
    Image(Image),
}

/// A picture, scaled to [`IMAGE_WIDTH`] and kept as straight-alpha RGBA8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// What a page says, as the pages show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub blocks: Vec<Block>,
    pub links: Vec<Link>,
}

/// A link the page holds: what it says, and where it goes, made whole
/// against the address of the page it was found on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub text: String,
    pub url: String,
}

/// What the screen asks of the browser.
pub enum Command {
    Fetch(String),
}

/// What the thread tells the screen.
pub enum Report {
    /// The page, or why it did not come.
    Loaded(Box<Result<Page, String>>),
}

pub struct Worker {
    inbox: Teller<Command>,
    worker: worker::Worker<Report>,
}

impl Worker {
    pub fn start(servers: Servers) -> Result<Worker> {
        let (inbox, asked) = worker::telling().context("make the browser thread's inbox")?;
        let agent = skyward_net::http::agent(servers);
        let worker = worker::Worker::start("browser", move |tell| {
            loop {
                let mut fds = [libc::pollfd { fd: asked.fd(), events: libc::POLLIN, revents: 0 }];
                if unsafe { libc::poll(fds.as_mut_ptr(), 1, -1) } < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                for command in asked.take() {
                    match command {
                        Command::Fetch(url) => {
                            let page = open(&agent, &url);
                            tell.tell(Report::Loaded(Box::new(page.map_err(|e| format!("{e:#}")))));
                        }
                    }
                }
            }
        })?;
        Ok(Worker { inbox, worker })
    }

    pub fn send(&self, command: Command) {
        self.inbox.tell(command);
    }

    pub fn told(&self) -> Vec<Report> {
        self.worker.events()
    }

    pub fn fd(&self) -> RawFd {
        self.worker.fd()
    }
}

/// Open `url` and read it.
fn open(agent: &ureq::Agent, url: &str) -> Result<Page> {
    let url = whole(url);
    let mut response = agent.get(&url).header("User-Agent", "Skyward").call().with_context(|| format!("open {url}"))?;
    let status = response.status();
    let body = response.body_mut().read_to_string().with_context(|| format!("read {url}"))?;
    anyhow::ensure!(status.is_success(), "{url} answered {status}");
    let title = between_ci(&body, "<title", "</title>").map(|t| text_of(&t)).unwrap_or_default();
    let links = links_in(&url, &body);
    let mut blocks = Vec::new();
    let mut shown = 0;
    for block in blocks_of(&url, &body) {
        match block {
            Raw::Text(text) => blocks.push(Block::Text(text)),
            // A picture that does not come is left out rather than said to
            // be missing: a page is read for what it shows.
            Raw::Picture(at) if shown < IMAGES => {
                if let Ok(image) = picture(agent, &at) {
                    shown += 1;
                    blocks.push(Block::Image(image));
                }
            }
            Raw::Picture(_) => {}
        }
    }
    Ok(Page { url, title, blocks, links })
}

/// `url` with the scheme a person leaves out put back.
pub fn whole(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    format!("https://{trimmed}")
}

/// What a page is made of before its pictures are fetched.
enum Raw {
    Text(String),
    /// The address of a picture, at the place in the page it comes.
    Picture(String),
}

/// The blocks of `html`, in the order they come.
fn blocks_of(base: &str, html: &str) -> Vec<Raw> {
    let mut out = Vec::new();
    let mut rest = html;
    loop {
        match find_ci(rest, "<img") {
            Some(at) => {
                let text = text_of(&rest[..at]);
                if !text.is_empty() {
                    out.push(Raw::Text(text));
                }
                let tail = &rest[at..];
                let end = tail.find('>').map_or(tail.len(), |i| i + 1);
                if let Some(src) = attribute(&tail[..end], "src") {
                    let url = against(base, &src);
                    if url.starts_with("http") {
                        out.push(Raw::Picture(url));
                    }
                }
                rest = &tail[end..];
            }
            None => {
                let text = text_of(rest);
                if !text.is_empty() {
                    out.push(Raw::Text(text));
                }
                break;
            }
        }
    }
    out
}

/// The picture at `url`, scaled to the width a page gives it.
fn picture(agent: &ureq::Agent, url: &str) -> Result<Image> {
    let mut response = agent.get(url).call().with_context(|| format!("open {url}"))?;
    let bytes = response.body_mut().read_to_vec().with_context(|| format!("read {url}"))?;
    anyhow::ensure!(bytes.len() <= IMAGE_BYTES, "{url} weighs {} bytes", bytes.len());
    let (w, h, rgba) = decode(&bytes).with_context(|| format!("decode {url}"))?;
    let (tw, th) = fit(w, h, IMAGE_WIDTH);
    Ok(Image { w: tw, h: th, rgba: skyward_ui::canvas::scaled(&rgba, w, h, tw, th) })
}

/// `w` × `h` brought within `widest` across, its height kept in step.
fn fit(w: u32, h: u32, widest: u32) -> (u32, u32) {
    if w <= widest || w == 0 {
        return (w.max(1), h.max(1));
    }
    let height = (h as u64 * widest as u64 / w as u64).max(1) as u32;
    (widest, height)
}

/// The pixels of `bytes`, which are a PNG or a JPEG, as straight-alpha
/// RGBA8.
fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return decode_png(bytes);
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return decode_jpeg(bytes);
    }
    anyhow::bail!("not a picture a recovery can draw")
}

fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
    // The palette and what of it is transparent live on the file's own
    // information, which the frame's output does not carry.
    let palette = reader.info().palette.clone();
    let trns = reader.info().trns.clone();
    let depth = reader.info().bit_depth;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let (w, h) = (info.width, info.height);
    let pixels = (w as usize) * (h as usize);
    let mut rgba = vec![0u8; pixels * 4];
    match info.color_type {
        png::ColorType::Rgba => rgba.copy_from_slice(&buf[..pixels * 4]),
        png::ColorType::Rgb => {
            for (to, from) in rgba.chunks_exact_mut(4).zip(buf.chunks_exact(3)) {
                to[..3].copy_from_slice(from);
                to[3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (to, from) in rgba.chunks_exact_mut(4).zip(buf.iter()) {
                to[..3].fill(*from);
                to[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (to, from) in rgba.chunks_exact_mut(4).zip(buf.chunks_exact(2)) {
                to[..3].fill(from[0]);
                to[3] = from[1];
            }
        }
        png::ColorType::Indexed => {
            anyhow::ensure!(depth == png::BitDepth::Eight, "an indexed picture of {depth:?} is not drawn");
            let palette = palette.context("an indexed picture without its palette")?;
            for (k, to) in rgba.chunks_exact_mut(4).enumerate() {
                let at = buf[k] as usize * 3;
                to[..3].copy_from_slice(&palette[at..at + 3]);
                to[3] = trns.as_ref().and_then(|a| a.get(buf[k] as usize).copied()).unwrap_or(255);
            }
        }
    }
    Ok((w, h, rgba))
}

fn decode_jpeg(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    let pixels = decoder.decode()?;
    let info = decoder.info().context("a JPEG without its size")?;
    let (w, h) = (info.width as u32, info.height as u32);
    let count = (w as usize) * (h as usize);
    let mut rgba = vec![255u8; count * 4];
    match pixels.len() {
        // Three a pixel, or one.
        n if n == count * 3 => {
            for (to, from) in rgba.chunks_exact_mut(4).zip(pixels.chunks_exact(3)) {
                to[..3].copy_from_slice(from);
            }
        }
        n if n == count => {
            for (to, from) in rgba.chunks_exact_mut(4).zip(pixels.iter()) {
                to[..3].fill(*from);
            }
        }
        n => anyhow::bail!("a JPEG of {n} bytes is not {w} × {h} of them"),
    }
    Ok((w, h, rgba))
}

/// The words of `html`, one line per block, with the scripts and the styles
/// left out and the entities read back as themselves.
fn text_of(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(end) = tail.find('>') else { break };
        let tag = &tail[1..end];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        rest = &tail[end + 1..];
        match name.as_str() {
            // Their contents are not words a reader wants.
            "script" | "style" | "noscript" if !closing => {
                let end_tag = format!("</{name}");
                match find_ci(rest, &end_tag) {
                    Some(i) => {
                        rest = &rest[i..];
                        if let Some(j) = rest.find('>') {
                            rest = &rest[j + 1..];
                        }
                    }
                    None => rest = "",
                }
            }
            "br" | "p" | "div" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre" | "section" | "article"
            | "header" | "footer" | "table" | "ul" | "ol" => out.push('\n'),
            "li" => out.push_str("\n• "),
            "td" | "th" => out.push(' '),
            _ => {}
        }
    }
    out.push_str(rest);
    tidy(&unescape(&out))
}

/// The links `html` holds, each with its address made whole against `base`.
fn links_in(base: &str, html: &str) -> Vec<Link> {
    let mut links = Vec::new();
    let mut rest = html;
    while let Some(at) = find_ci(rest, "<a ") {
        let tail = &rest[at..];
        let Some(end) = tail.find('>') else { break };
        let open = &tail[..end];
        rest = &tail[end + 1..];
        let Some(href) = attribute(open, "href") else { continue };
        let close = find_ci(rest, "</a>").unwrap_or(rest.len().min(400));
        let said = tidy(&text_of(&rest[..close])).replace('\n', " ");
        let said = said.trim();
        if said.is_empty() {
            continue;
        }
        let url = against(base, &href);
        // Only what a recovery can open: no scripts, no mail, no anchors.
        if !url.starts_with("http://") && !url.starts_with("https://") {
            continue;
        }
        links.push(Link { text: said.to_string(), url });
        if links.len() >= 120 {
            break;
        }
    }
    links
}

/// The value of the attribute named `name` in a tag's text, without its
/// quotes.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = find_ci(tag, &format!("{name}="))?;
    let after = &tag[at + name.len() + 1..];
    let quote = after.chars().next()?;
    let value = match quote {
        '"' | '\'' => {
            let body = &after[1..];
            let end = body.find(quote)?;
            &body[..end]
        }
        _ => {
            let end = after.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(after.len());
            &after[..end]
        }
    };
    Some(unescape(value))
}

/// `href` made whole against `base`.
fn against(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if href.starts_with('#') || href.is_empty() || href.starts_with("data:") || href.starts_with("javascript:") {
        return String::new();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    let host = rest.split('/').next().unwrap_or(rest);
    if href.starts_with('/') {
        return format!("{scheme}://{host}{href}");
    }
    // A relative address is taken from the folder the page is in.
    let folder = match rest.rfind('/') {
        Some(at) if at > host.len() => &rest[..at],
        _ => host,
    };
    format!("{scheme}://{folder}/{href}")
}

/// Where `needle` first is in `haystack`, ignoring case.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    lower.find(&needle)
}

/// What is between `open` and `close`, ignoring case.
fn between_ci(haystack: &str, open: &str, close: &str) -> Option<String> {
    let at = find_ci(haystack, open)?;
    let after = &haystack[at..];
    let start = after.find('>')? + 1;
    let body = &after[start..];
    let end = find_ci(body, close)?;
    Some(body[..end].to_string())
}

/// The five entities XML and HTML write, and the numbered ones, read back as
/// themselves.
fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let (text, skip) = if after.starts_with("&quot;") {
            ("\"", 6)
        } else if after.starts_with("&apos;") {
            ("'", 6)
        } else if after.starts_with("&lt;") {
            ("<", 4)
        } else if after.starts_with("&gt;") {
            (">", 4)
        } else if after.starts_with("&amp;") {
            ("&", 5)
        } else if after.starts_with("&nbsp;") {
            (" ", 6)
        } else if let Some(end) = after.find(';').filter(|e| *e <= 10) {
            let number = &after[1..end];
            let digit = number
                .strip_prefix('#')
                .map(|n| n.strip_prefix('x').map(|h| u32::from_str_radix(h, 16)).unwrap_or_else(|| n.parse()));
            match digit.and_then(|d| d.ok()).and_then(char::from_u32) {
                Some(c) => {
                    out.push(c);
                    rest = &after[end + 1..];
                    continue;
                }
                None => ("&", 1),
            }
        } else {
            ("&", 1)
        };
        out.push_str(text);
        rest = &after[skip..];
    }
    out.push_str(rest);
    out
}

/// The lines of `text`, trimmed, with the blank ones run together and the
/// ends taken off.
fn tidy(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() && out.last().is_none_or(|last| last.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|line| line.is_empty()) {
        out.pop();
    }
    out.join("\n")
}
