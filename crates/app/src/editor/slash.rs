//! Block catalog behind the slash menu and block menu's "Turn into".

use gpui_kit::assets::IconName;
use rushes_core::BlockKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockType {
    pub kind: BlockKind,
    pub icon: IconName,
    pub description: &'static str,
    aliases: &'static [&'static str],
}

impl BlockType {
    pub fn label(&self) -> &'static str {
        self.kind.label()
    }

    fn matches(&self, query: &str) -> bool {
        std::iter::once(self.label()).chain(self.aliases.iter().copied()).any(|term| {
            normalize(term).starts_with(query)
                || term.split(|c: char| !c.is_alphanumeric()).any(|word| normalize(word).starts_with(query))
        })
    }
}

pub const BLOCK_TYPES: [BlockType; 14] = [
    BlockType { kind: BlockKind::Paragraph, icon: IconName::Pilcrow, description: "Plain text", aliases: &["paragraph", "plain"] },
    BlockType { kind: BlockKind::Heading1, icon: IconName::Heading1, description: "Large section heading", aliases: &["h1", "title"] },
    BlockType { kind: BlockKind::Heading2, icon: IconName::Heading2, description: "Medium section heading", aliases: &["h2", "subtitle"] },
    BlockType { kind: BlockKind::Heading3, icon: IconName::Heading3, description: "Small section heading", aliases: &["h3"] },
    BlockType { kind: BlockKind::Bulleted, icon: IconName::List, description: "Simple bulleted list", aliases: &["ul", "bullet", "unordered"] },
    BlockType { kind: BlockKind::Numbered, icon: IconName::ListOrdered, description: "List with numbering", aliases: &["ol", "ordered"] },
    BlockType { kind: BlockKind::Todo, icon: IconName::ListTodo, description: "Track tasks with a checkbox", aliases: &["todo", "task", "checkbox"] },
    BlockType { kind: BlockKind::Quote, icon: IconName::TextQuote, description: "Capture a quote", aliases: &["blockquote", "citation"] },
    BlockType { kind: BlockKind::Callout, icon: IconName::Lightbulb, description: "Make a note stand out", aliases: &["note", "tip", "info"] },
    BlockType { kind: BlockKind::Code, icon: IconName::Code, description: "Code snippet", aliases: &["snippet", "pre"] },
    BlockType { kind: BlockKind::Divider, icon: IconName::SeparatorHorizontal, description: "Separate sections", aliases: &["hr", "line", "separator", "rule"] },
    BlockType { kind: BlockKind::TalkingPoint, icon: IconName::Mic, description: "An idea to say in your own words", aliases: &["point", "idea", "ad-lib", "riff", "unscripted"] },
    BlockType { kind: BlockKind::BRoll, icon: IconName::Clapperboard, description: "Footage to cut away to", aliases: &["broll", "footage", "cutaway", "shot"] },
    BlockType { kind: BlockKind::OnScreen, icon: IconName::Type, description: "Text overlay shown in the video", aliases: &["onscreen", "overlay", "lower third", "caption"] },
];

pub fn filter(query: &str) -> Vec<&'static BlockType> {
    let query = normalize(query);
    let (mut prefix, rest): (Vec<_>, Vec<_>) =
        BLOCK_TYPES.iter().filter(|ty| ty.matches(&query)).partition(|ty| normalize(ty.label()).starts_with(&query));
    prefix.extend(rest);
    prefix
}

pub fn typed_slash(previous: &str, text: &str, cursor: usize) -> Option<usize> {
    let slash = cursor.checked_sub(1)?;
    if text.as_bytes().get(slash) != Some(&b'/') || !text[..slash].chars().next_back().is_none_or(char::is_whitespace) {
        return None;
    }
    let prefix: usize = previous.chars().zip(text.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
    let suffix: usize = previous[prefix..]
        .chars()
        .rev()
        .zip(text[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (prefix <= slash && slash < text.len() - suffix).then_some(slash)
}

fn normalize(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}
