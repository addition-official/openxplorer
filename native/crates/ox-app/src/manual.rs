// SPDX-License-Identifier: AGPL-3.0-only
//! The user manual as the Help window shows it (CMD-033): topics, each a
//! title and short sections of text, bullets and numbered steps.
//!
//! `resources/manual.md` is compiled into the program, so every package
//! installs it and it opens without a network. It is written with four
//! marks, each at the start of a line, and nothing else is markup:
//!
//! - `## Title` starts a topic,
//! - `### Heading` starts a section of it,
//! - `- text` is a bullet, and `1. text` (any number) a step,
//! - any other line is a paragraph.
//!
//! Lines before the first topic, the file's comment, are not text. Each
//! title, heading, paragraph, bullet and step is one message of its own
//! for the translators (`native/tools/i18n.py` reads the file by the same
//! rules), so a change to one sentence leaves the rest of a topic's
//! translation alone. A topic is known to the code by its English title
//! ([`Topic::id`]), which is what F1 asks for.

/// The manual, with an HTML comment before its first topic.
const MANUAL: &str = include_str!("../resources/manual.md");

/// One piece of a topic, in the language shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    /// The heading of a section.
    Heading(String),
    /// A paragraph of text.
    Paragraph(String),
    /// Points in no order.
    Bullets(Vec<String>),
    /// Steps to take in order.
    Steps(Vec<String>),
}

/// A topic of the manual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Topic {
    /// The English title, by which the code names the topic.
    pub(crate) id: &'static str,
    /// The title in the language shown.
    pub(crate) title: String,
    /// What the topic says, top to bottom.
    pub(crate) blocks: Vec<Block>,
}

/// What a line of the manual is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line<'a> {
    Topic(&'a str),
    Heading(&'a str),
    Bullet(&'a str),
    Step(&'a str),
    Paragraph(&'a str),
    Blank,
}

/// The text of `line` after a step's number, a dot and a space, when it
/// starts with them.
fn step_text(line: &str) -> Option<&str> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let text = line[digits..].strip_prefix(". ")?;
    (digits > 0).then_some(text)
}

/// Reads one line of the manual.
fn line_kind(line: &str) -> Line<'_> {
    let line = line.trim();
    if line.is_empty() {
        Line::Blank
    } else if let Some(title) = line.strip_prefix("## ") {
        Line::Topic(title.trim())
    } else if let Some(heading) = line.strip_prefix("### ") {
        Line::Heading(heading.trim())
    } else if let Some(bullet) = line.strip_prefix("- ") {
        Line::Bullet(bullet.trim())
    } else if let Some(step) = step_text(line) {
        Line::Step(step.trim())
    } else {
        Line::Paragraph(line)
    }
}

/// The topics of `manual`, each text passed through `translate`.
fn parse(manual: &'static str, translate: impl Fn(&str) -> String) -> Vec<Topic> {
    let mut topics: Vec<Topic> = Vec::new();
    for line in manual.lines() {
        let kind = line_kind(line);
        if let Line::Topic(title) = kind {
            topics.push(Topic {
                id: title,
                title: translate(title),
                blocks: Vec::new(),
            });
            continue;
        }
        // The comment before the first topic is not text.
        let Some(topic) = topics.last_mut() else {
            continue;
        };
        match (kind, topic.blocks.last_mut()) {
            (Line::Bullet(text), Some(Block::Bullets(items)))
            | (Line::Step(text), Some(Block::Steps(items))) => {
                items.push(translate(text));
            }
            (Line::Bullet(text), _) => topic.blocks.push(Block::Bullets(vec![translate(text)])),
            (Line::Step(text), _) => topic.blocks.push(Block::Steps(vec![translate(text)])),
            (Line::Heading(text), _) => topic.blocks.push(Block::Heading(translate(text))),
            (Line::Paragraph(text), _) => topic.blocks.push(Block::Paragraph(translate(text))),
            (Line::Topic(_) | Line::Blank, _) => {}
        }
    }
    topics
}

/// The manual's topics in order, in the language shown.
pub(crate) fn topics() -> Vec<Topic> {
    parse(MANUAL, ox_core::i18n::gettext)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text of `topic`, its title first.
    fn texts(topic: &Topic) -> Vec<&str> {
        let mut texts = vec![topic.title.as_str()];
        for block in &topic.blocks {
            match block {
                Block::Heading(text) | Block::Paragraph(text) => texts.push(text),
                Block::Bullets(items) | Block::Steps(items) => texts.extend(items.iter().map(String::as_str)),
            }
        }
        texts
    }

    /// The four marks make topics, sections, bullets and steps; the
    /// marks themselves are not part of any text, and the comment before
    /// the first topic is left out.
    ///
    /// parity: CMD-033
    #[test]
    fn the_marks_of_the_manual_become_its_structure() {
        let manual = "<!-- a comment -->\nnot text\n\n## First topic\n\nAn opening line.\n\n### Do a thing\n\n\
                      1. Press this.\n2. Then that.\n\n- One point.\n- Another - with a dash.\n\n## Second\n\n\
                      ### Only a heading\n10. A tenth step.\n3.5 is a number, not a step.\n";
        let topics = parse(manual, str::to_owned);

        assert_eq!(topics.len(), 2);
        assert_eq!(topics[0].id, "First topic");
        assert_eq!(
            topics[0].blocks,
            [
                Block::Paragraph("An opening line.".to_owned()),
                Block::Heading("Do a thing".to_owned()),
                Block::Steps(vec!["Press this.".to_owned(), "Then that.".to_owned()]),
                Block::Bullets(vec!["One point.".to_owned(), "Another - with a dash.".to_owned()]),
            ]
        );
        assert_eq!(
            topics[1].blocks,
            [
                Block::Heading("Only a heading".to_owned()),
                Block::Steps(vec!["A tenth step.".to_owned()]),
                Block::Paragraph("3.5 is a number, not a step.".to_owned()),
            ]
        );
    }

    /// Each piece is translated by itself, so one changed sentence does
    /// not lose a topic's translation; the topic keeps its English name.
    ///
    /// parity: CMD-033
    #[test]
    fn each_piece_is_translated_by_itself() {
        let topics = parse("## Title\n### Heading\nText.\n- Point.\n1. Step.\n", |text| {
            format!("<{text}>")
        });
        assert_eq!(topics[0].id, "Title");
        assert_eq!(
            texts(&topics[0]),
            ["<Title>", "<Heading>", "<Text.>", "<Point.>", "<Step.>"]
        );
    }

    /// The manual that ships is written for reading: every topic has a
    /// title and sections, a section's heading is followed by text, every
    /// piece is short, and no mark of the file or of Markdown is left in
    /// a text. One arrow, " > ", leads through menus.
    ///
    /// parity: CMD-033
    #[test]
    fn the_shipped_manual_is_short_pieces_without_markup() {
        let topics = parse(MANUAL, str::to_owned);
        assert!(topics.len() >= 10, "the manual has its topics");
        let mut titles: Vec<&str> = topics.iter().map(|topic| topic.id).collect();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), topics.len(), "no two topics share a title");
        for topic in &topics {
            let headings = topic
                .blocks
                .iter()
                .filter(|block| matches!(block, Block::Heading(_)));
            assert!(headings.count() >= 1, "{} has sections", topic.id);
            assert!(
                !matches!(topic.blocks.last(), Some(Block::Heading(_))),
                "{} ends in text",
                topic.id
            );
            for pair in topic.blocks.windows(2) {
                let two_headings = matches!(pair, [Block::Heading(_), Block::Heading(_)]);
                assert!(!two_headings, "{}: a heading without text", topic.id);
            }
            for text in texts(topic) {
                assert!(!text.is_empty(), "{}: an empty piece", topic.id);
                assert!(text.chars().count() <= 230, "{}: too long: {text}", topic.id);
                for mark in ["#", "**", "__", "`", "<!--", "›", "](", "  "] {
                    assert!(!text.contains(mark), "{}: {mark:?} in: {text}", topic.id);
                }
                assert!(
                    !text.starts_with("- ") && !text.starts_with('*') && step_text(text).is_none(),
                    "{}: a list mark in: {text}",
                    topic.id
                );
                assert!(
                    !text.contains('>') || text.contains(" > "),
                    "{}: {text}",
                    topic.id
                );
            }
        }
    }
}
