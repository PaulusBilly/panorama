//! A release's notes, as the update dialog shows them: the HTML GitHub renders them to, cut to
//! what a friend wants to read. Download links, checksums and the licence are for the release
//! page.

/// One stretch of text, bold or not.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
}

/// One block of a release's notes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Block {
    Heading(String),
    Paragraph(Vec<Run>),
    Bullet(Vec<Run>),
}

/// Headings that start the part of the notes meant for the release page.
const PAGE_ONLY: [&str; 5] = ["download", "sha-256", "checksum", "licence", "license"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Heading,
    Paragraph,
    Bullet,
}

/// Collects text into the block being read.
#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    open: Option<Kind>,
    runs: Vec<Run>,
    bold: usize,
    /// Inside a table, which the dialog leaves to the release page.
    skipping: usize,
    done: bool,
}

impl Reader {
    fn start(&mut self, kind: Kind) {
        self.flush();
        self.open = Some(kind);
    }

    fn text(&mut self, text: &str) {
        if self.skipping > 0 {
            return;
        }
        let bold = self.bold > 0;
        let mut text = collapse(text);
        let at_start = self.runs.iter().all(|run| run.text.is_empty());
        if at_start {
            text = text.trim_start().to_string();
        }
        if text.is_empty() {
            return;
        }
        self.open.get_or_insert(Kind::Paragraph);
        match self.runs.last_mut() {
            Some(last) if last.bold == bold => last.text.push_str(&text),
            _ => self.runs.push(Run { text, bold }),
        }
    }

    fn flush(&mut self) {
        let kind = self.open.take();
        let mut runs = std::mem::take(&mut self.runs);
        if let Some(last) = runs.last_mut() {
            last.text = last.text.trim_end().to_string();
        }
        runs.retain(|run| !run.text.is_empty());
        let Some(kind) = kind.filter(|_| !runs.is_empty()) else {
            return;
        };
        self.blocks.push(match kind {
            Kind::Heading => {
                let heading: String = runs.into_iter().map(|run| run.text).collect();
                let lower = heading.to_lowercase();
                if PAGE_ONLY.iter().any(|page| lower.starts_with(page)) {
                    self.done = true;
                    return;
                }
                Block::Heading(heading)
            }
            Kind::Paragraph => Block::Paragraph(runs),
            Kind::Bullet => Block::Bullet(runs),
        });
    }

    fn tag(&mut self, tag: &str) {
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        match (name.as_str(), closing) {
            ("table" | "pre", false) => self.skipping += 1,
            ("table" | "pre", true) => self.skipping = self.skipping.saturating_sub(1),
            _ if self.skipping > 0 => {}
            // A list with blank lines between items wraps each item in a paragraph.
            ("p", false) if self.open == Some(Kind::Bullet) && self.runs.is_empty() => {}
            ("p", false) => self.start(Kind::Paragraph),
            ("li", false) => self.start(Kind::Bullet),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => self.start(Kind::Heading),
            ("p" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol", true)
            | ("ul" | "ol", false) => self.flush(),
            ("strong" | "b", false) => self.bold += 1,
            ("strong" | "b", true) => self.bold = self.bold.saturating_sub(1),
            ("br", _) => self.text(" "),
            _ => {}
        }
    }
}

/// Reads GitHub's HTML for a release into blocks, stopping at the first heading for the release
/// page.
pub fn parse(html: &str) -> Vec<Block> {
    let mut reader = Reader::default();
    let mut rest = html;
    while !rest.is_empty() && !reader.done {
        match rest.find('<') {
            Some(0) => {
                let Some(end) = rest.find('>') else {
                    break;
                };
                reader.tag(&rest[1..end]);
                rest = &rest[end + 1..];
            }
            Some(at) => {
                reader.text(&unescape(&rest[..at]));
                rest = &rest[at..];
            }
            None => {
                reader.text(&unescape(rest));
                rest = "";
            }
        }
    }
    if !reader.done {
        reader.flush();
    }
    reader.blocks
}

/// Runs of whitespace, newlines included, as one space.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// Replaces HTML and XML character references with their characters.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|end| *end <= 10);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(runs: &[Run]) -> String {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    const NOTES: &str = "<p><strong>Everyone in a watch party needs 0.3.3.</strong> Update before hosting.</p>\n<h2>Watch parties</h2>\n<ul>\n<li>The host’s film loads\npaused.</li>\n<li>Open <a href=\"https://x\">Settings</a> → <code>Streaming</code>.</li>\n</ul>\n<h2>Download</h2>\n<ul><li><a href=\"https://x/y.dmg\">Mac</a></li></ul>\n<h3>SHA-256 checksums</h3><table><tr><td>a</td></tr></table>";

    #[test]
    fn the_notes_stop_where_the_release_page_takes_over() {
        let blocks = parse(NOTES);
        assert_eq!(blocks.len(), 4, "{blocks:?}");
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![
                Run {
                    text: "Everyone in a watch party needs 0.3.3.".into(),
                    bold: true
                },
                Run {
                    text: " Update before hosting.".into(),
                    bold: false
                },
            ])
        );
        assert_eq!(blocks[1], Block::Heading("Watch parties".into()));
        assert!(
            matches!(&blocks[2], Block::Bullet(runs) if text(runs) == "The host’s film loads paused.")
        );
        assert!(
            matches!(&blocks[3], Block::Bullet(runs) if text(runs) == "Open Settings → Streaming.")
        );
    }

    #[test]
    fn a_table_is_left_to_the_release_page() {
        let blocks = parse("<p>Before</p><table><tr><td>cell</td></tr></table><p>After</p>");
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[1], Block::Paragraph(runs) if text(runs) == "After"));
    }

    #[test]
    fn character_references_become_characters() {
        assert_eq!(
            unescape("&lt;p&gt;Tom &amp; Jerry&#39;s &#x2192; &quot;go&quot;"),
            "<p>Tom & Jerry's → \"go\""
        );
        assert_eq!(unescape("fish & chips;"), "fish & chips;");
        assert_eq!(unescape("&bogus;"), "&bogus;");
    }

    #[test]
    fn a_loose_list_keeps_its_bullets() {
        let blocks = parse("<ul>\n<li>\n<p>One</p>\n</li>\n<li>\n<p>Two</p>\n</li>\n</ul>");
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(&blocks[1], Block::Bullet(runs) if text(runs) == "Two"));
    }

    #[test]
    fn loose_text_reads_as_a_paragraph() {
        let blocks = parse("Just words<br>on two lines");
        assert!(
            matches!(&blocks[..], [Block::Paragraph(runs)] if text(runs) == "Just words on two lines")
        );
    }
}
