//! Compact sample workspace for onboarding ("Start with sample videos").

use std::collections::BTreeMap;

use chrono::{TimeDelta, Utc};
use uuid::Uuid;

use crate::model::{
    Block, BlockKind, Document, DocumentId, DocumentKind, PropertyDef, PropertyId, PropertyKind, PropertyValue,
    SelectOption, TagColor, Video, VideoFormat, VideoStatus,
};

pub(crate) struct SampleWorkspace {
    pub properties: Vec<PropertyDef>,
    pub videos: Vec<(Video, Vec<Document>)>,
}

pub(crate) fn sample_workspace() -> SampleWorkspace {
    let priority = PropertyDef {
        id: PropertyId::new(),
        name: "Priority".to_string(),
        kind: PropertyKind::Select {
            options: [("High", TagColor::Red), ("Medium", TagColor::Yellow), ("Low", TagColor::Gray)]
                .into_iter()
                .map(|(name, color)| SelectOption {
                    id: Uuid::now_v7().simple().to_string(),
                    name: name.to_string(),
                    color,
                })
                .collect(),
        },
        position: 0,
    };
    let select = |name: &str| {
        let id = priority.kind.options().iter().find(|o| o.name == name).map(|o| o.id.clone());
        BTreeMap::from([(priority.id, PropertyValue::Select(id))])
    };
    let today = Utc::now().date_naive();
    let b = |kind, text: &str| Block::new(kind, text);

    let items = vec![
        (
            Video {
                icon: Some("🦀".into()),
                status: VideoStatus::Editing,
                format: VideoFormat::LongForm,
                publish_date: today.checked_add_signed(TimeDelta::days(5)),
                tags: vec!["rust".into(), "tutorial".into()],
                hook: "Predict what the borrow checker will say before you hit save.".into(),
                properties: select("High"),
                ..Video::new("Rust Ownership Explained in 10 Minutes")
            },
            vec![
                b(BlockKind::Heading2, "Hook"),
                b(
                    BlockKind::Paragraph,
                    "In ten minutes you'll predict what the borrow checker will say before you hit save.",
                ),
                b(BlockKind::BRoll, "Compiler errors scrolling past, then a clean `cargo build`."),
                b(BlockKind::OnScreen, "Rule 1: one owner"),
                b(BlockKind::Heading2, "Core rules"),
                b(BlockKind::TalkingPoint, "Every value has one owner; borrowing lends without moving."),
                b(BlockKind::Todo, "Record A-roll and screen capture"),
            ],
            vec![b(BlockKind::Bulleted, "Keep examples under 10 lines.")],
        ),
        (
            Video {
                icon: Some("🐍".into()),
                status: VideoStatus::Scripting,
                format: VideoFormat::Short,
                publish_date: today.checked_add_signed(TimeDelta::days(2)),
                tags: vec!["python".into(), "shorts".into()],
                hook: "Stop debugging Python with print().".into(),
                properties: select("Medium"),
                ..Video::new("Stop Using print() to Debug Python")
            },
            vec![
                b(BlockKind::Heading2, "Hook"),
                b(BlockKind::Paragraph, "Drop `breakpoint()` on the line you care about and inspect state live."),
                b(BlockKind::OnScreen, "f\"{total=}\" → total=42"),
            ],
            Vec::new(),
        ),
        (
            Video {
                icon: Some("💡".into()),
                status: VideoStatus::Idea,
                format: VideoFormat::LongForm,
                tags: vec!["sqlite".into()],
                hook: "One local file beats a database server for desktop apps.".into(),
                properties: select("Low"),
                ..Video::new("Why Every Developer Should Learn SQLite")
            },
            vec![
                b(BlockKind::Heading2, "Angles"),
                b(BlockKind::TalkingPoint, "Zero setup, WAL mode concurrency, single-file backups."),
            ],
            Vec::new(),
        ),
    ];

    let now = Utc::now();
    let videos = items
        .into_iter()
        .enumerate()
        .map(|(index, (mut video, script, notes))| {
            video.position = index as f64;
            let doc = |kind, title: &str, blocks: Vec<Block>, position| Document {
                id: DocumentId::new(),
                video_id: video.id,
                kind,
                title: title.to_string(),
                blocks: if blocks.is_empty() { vec![Block::paragraph("")] } else { blocks },
                position,
                updated_at: now,
            };
            let docs = vec![doc(DocumentKind::Script, "Script", script, 0), doc(DocumentKind::Notes, "Notes", notes, 1)];
            (video, docs)
        })
        .collect();
    SampleWorkspace { properties: vec![priority], videos }
}
