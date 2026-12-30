//! The note (`card`) and written answer (`answer`) cards: a small Markdown
//! subset laid out once, when the card appears. No link is ever live.

use super::geometry::Rect;
use super::scene::Prim;
use super::{Font, Measure, Rgba};

pub const INK: Rgba = Rgba::hex(0x15171C);
pub const INK2: Rgba = Rgba::hex(0x5A606C);
pub const SURFACE: Rgba = Rgba::hex(0xFFFFFF);
const SUNKEN: Rgba = Rgba::hex(0xF2F3F5);

/// The "Freefall" line that starts every card, so none passes for a system
/// message or another app's.
pub const HEADER: f64 = 34.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// What the card takes on screen.
    pub size: [f64; 2],
    /// Height of the body, which scrolls when the card is shorter.
    pub body_height: f64,
    /// The body, its top left at 0,0.
    pub body: Vec<Prim>,
}

impl Card {
    /// How far the body can scroll.
    pub fn overflow(&self, s: f64) -> f64 {
        (self.body_height - (self.size[1] - HEADER * s)).max(0.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(usize, String),
    Paragraph(String),
    Bullet(String),
    Numbered(String, String),
    Code(String),
    Rule,
}

/// Bold and code marks go; the words stay.
fn plain(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

fn numbered(line: &str) -> Option<(&str, &str)> {
    let end = line.find(|c: char| !c.is_ascii_digit())?;
    let rest = line[end..].strip_prefix(['.', ')'])?;
    ((1..=3).contains(&end) && rest.starts_with(char::is_whitespace)).then(|| (&line[..end], rest.trim()))
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    fn flush(para: &mut Vec<&str>, out: &mut Vec<Block>) {
        if !para.is_empty() {
            out.push(Block::Paragraph(plain(&para.join(" "))));
            para.clear();
        }
    }
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            flush(&mut para, &mut out);
            code = match code.take() {
                Some(c) => {
                    out.push(Block::Code(c.join("\n")));
                    None
                }
                None => Some(Vec::new()),
            };
            continue;
        }
        if let Some(c) = &mut code {
            c.push(raw);
            continue;
        }
        let hashes = line.len() - line.trim_start_matches('#').len();
        let block = if line.is_empty() {
            None
        } else if (1..=3).contains(&hashes) && line[hashes..].starts_with(' ') {
            Some(Block::Heading(hashes, plain(line[hashes..].trim())))
        } else if matches!(line, "---" | "***") {
            Some(Block::Rule)
        } else if let Some(t) = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m)) {
            Some(Block::Bullet(plain(t.trim())))
        } else if let Some((n, t)) = numbered(line) {
            Some(Block::Numbered(n.into(), plain(t)))
        } else {
            para.push(line);
            continue;
        };
        flush(&mut para, &mut out);
        out.extend(block);
    }
    if let Some(c) = code {
        out.push(Block::Code(c.join("\n")));
    }
    flush(&mut para, &mut out);
    out
}

/// Lay out a card. `answer`: the wide one with Markdown; else a short note.
pub fn layout(text: &str, answer: bool, accent: Rgba, s: f64, m: &dyn Measure) -> Card {
    let (pad, font) = (
        14.0 * s,
        Font {
            size: 13.0 * s,
            bold: false,
            mono: false,
        },
    );
    if !answer {
        let t = m.text(text, font, 240.0 * s);
        let body = vec![Prim::text([pad, 0.0, t[0], t[1]], text, font, INK)];
        let height = t[1] + 12.0 * s;
        return Card {
            size: [(t[0] + 2.0 * pad).max(130.0 * s), HEADER * s + height],
            body_height: height,
            body,
        };
    }
    let width = 380.0 * s;
    let inner = width - 2.0 * pad;
    let mut body = Vec::new();
    let mut y = 0.0;
    for b in blocks(text) {
        let mut put = |text: &str, font: Font, x: f64, w: f64| -> f64 {
            let h = m.text(text, font, w)[1];
            body.push(Prim::text([x, y, w, h], text, font, INK));
            h
        };
        let indent = 26.0 * s;
        let bold = |size: f64| Font {
            size: size * s,
            bold: true,
            mono: false,
        };
        let h = match &b {
            Block::Heading(level, t) => put(t, bold(if *level == 1 { 16.0 } else { 14.0 }), pad, inner),
            Block::Paragraph(t) => put(t, font, pad, inner),
            Block::Bullet(t) => {
                let h = put(t, font, pad + indent, inner - indent);
                let r = 2.5 * s;
                body.push(Prim::Oval {
                    r: [pad + 8.0 * s - r, y + 9.0 * s - r, 2.0 * r, 2.0 * r],
                    color: accent,
                });
                h
            }
            Block::Numbered(n, t) => {
                let h = put(t, font, pad + indent, inner - indent).max(18.0 * s);
                let r = [pad, y, 18.0 * s, 18.0 * s];
                body.push(Prim::Oval { r, color: accent });
                body.push(Prim::centred(r, n, bold(11.0), SURFACE));
                h
            }
            Block::Code(t) => {
                let mono = Font {
                    size: 12.0 * s,
                    bold: false,
                    mono: true,
                };
                let gap = 8.0 * s;
                let h = m.text(t, mono, inner - 2.0 * gap)[1];
                let r: Rect = [pad, y, inner, h + 2.0 * gap];
                body.push(Prim::Fill {
                    r,
                    radius: 6.0 * s,
                    color: SUNKEN,
                });
                body.push(Prim::text([r[0] + gap, y + gap, inner - 2.0 * gap, h], t, mono, INK));
                r[3]
            }
            Block::Rule => {
                body.push(Prim::Fill {
                    r: [pad, y, inner, s],
                    radius: 0.0,
                    color: INK2.fade(0.3),
                });
                s
            }
        };
        y += h + 8.0 * s;
    }
    let body_height = y + 6.0 * s;
    Card {
        size: [width, (HEADER * s + body_height).min(420.0 * s)],
        body_height,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::FakeMeasure;

    #[test]
    fn reads_the_markdown_subset() {
        let text = "# Title\none **bold**\ntwo\n\n- a `b`\n2. next\n---\n```\nx  y\n```\nend";
        assert_eq!(
            blocks(text),
            [
                Block::Heading(1, "Title".into()),
                Block::Paragraph("one bold two".into()),
                Block::Bullet("a b".into()),
                Block::Numbered("2".into(), "next".into()),
                Block::Rule,
                Block::Code("x  y".into()),
                Block::Paragraph("end".into()),
            ]
        );
        assert_eq!(blocks("```\nopen"), [Block::Code("open".into())]);
        assert_eq!(blocks("2026 was #1"), [Block::Paragraph("2026 was #1".into())]);
    }

    #[test]
    fn a_long_answer_scrolls_and_a_note_fits_its_text() {
        let long = layout(&"word ".repeat(700), true, INK, 1.0, &FakeMeasure);
        assert_eq!(long.size, [380.0, 420.0]);
        assert!(long.overflow(1.0) > 0.0);
        let note = layout("Hi", false, INK, 2.0, &FakeMeasure);
        assert_eq!((note.size[0], note.overflow(2.0)), (260.0, 0.0));
    }
}
