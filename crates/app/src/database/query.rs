//! Filtering, sorting and column resolution for a [`DatabaseView`].

use std::cmp::Ordering;

use chrono::{DateTime, NaiveDate, Utc};
use rushes_core::{
    BuiltinField, Column, ColumnLayout, DatabaseView, FilterSpec, PropertyDef, PropertyKind, PropertyValue, RunStatus,
    SortDirection, SortSpec, UploadStatus, VideoFormat, VideoRow, VideoStatus, YoutubeState,
};

const LEFT_YOUTUBE_RANK: usize = 6;

pub fn apply_filter(rows: &[VideoRow], filter: &FilterSpec) -> Vec<usize> {
    let terms = search_terms(&filter.search);
    rows.iter().enumerate().filter(|(_, r)| matches_filter(r, filter, &terms)).map(|(ix, _)| ix).collect()
}

pub fn apply_sorts(rows: &[VideoRow], indices: &mut [usize], sorts: &[SortSpec], properties: &[PropertyDef]) {
    let mut keyed: Vec<(Vec<SortKey>, usize)> = indices
        .iter()
        .map(|&ix| (sorts.iter().map(|s| sort_key(&rows[ix], s.column, properties)).collect(), ix))
        .collect();
    keyed.sort_by(|(a_keys, a_ix), (b_keys, b_ix)| {
        sorts
            .iter()
            .zip(a_keys.iter().zip(b_keys))
            .map(|(s, (a, b))| a.compare(b, s.direction))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| manual_order(&rows[*a_ix], &rows[*b_ix]))
    });
    for (slot, (_, ix)) in indices.iter_mut().zip(keyed) {
        *slot = ix;
    }
}

pub fn view_rows(rows: &[VideoRow], view: &DatabaseView, properties: &[PropertyDef]) -> Vec<usize> {
    let mut indices = apply_filter(rows, &view.filter);
    apply_sorts(rows, &mut indices, &view.sorts, properties);
    indices
}

pub fn resolve_columns(view: &DatabaseView, properties: &[PropertyDef]) -> Vec<ColumnLayout> {
    let exists = |col: &Column| match col {
        Column::Builtin(_) => true,
        Column::Custom(id) => properties.iter().any(|p| p.id == *id),
    };
    let title = view.columns.iter().find(|l| l.column == Column::Builtin(BuiltinField::Title)).map_or_else(
        || column_layout(Column::Builtin(BuiltinField::Title), properties, true),
        |l| ColumnLayout { visible: true, ..l.clone() },
    );
    let mut columns = vec![title];
    for layout in &view.columns {
        if exists(&layout.column) && !columns.iter().any(|k| k.column == layout.column) {
            columns.push(layout.clone());
        }
    }
    for field in BuiltinField::ALL {
        let col = Column::Builtin(field);
        if !columns.iter().any(|k| k.column == col) {
            columns.push(column_layout(col, properties, true));
        }
    }
    let mut custom: Vec<&PropertyDef> = properties.iter().collect();
    custom.sort_by_key(|p| p.position);
    for p in custom {
        let col = Column::Custom(p.id);
        if !columns.iter().any(|k| k.column == col) {
            columns.push(column_layout(col, properties, false));
        }
    }
    columns
}

pub fn visible_columns(view: &DatabaseView, properties: &[PropertyDef]) -> Vec<ColumnLayout> {
    resolve_columns(view, properties).into_iter().filter(|l| l.visible).collect()
}

pub fn active_filter_count(filter: &FilterSpec) -> usize {
    usize::from(!filter.statuses.is_empty()) + usize::from(!filter.formats.is_empty())
}

pub fn hide_archived_applies(filter: &FilterSpec) -> bool {
    filter.statuses.is_empty()
}

pub fn hidden_archived(rows: &[VideoRow], filter: &FilterSpec) -> usize {
    if !filter.hide_archived || !hide_archived_applies(filter) {
        return 0;
    }
    let shown = FilterSpec { hide_archived: false, ..filter.clone() };
    let terms = search_terms(&shown.search);
    rows.iter().filter(|r| r.video.status == VideoStatus::Archived && matches_filter(r, &shown, &terms)).count()
}

pub fn status_visible(status: VideoStatus, filter: &FilterSpec) -> bool {
    if !filter.statuses.is_empty() {
        return filter.statuses.contains(&status);
    }
    !(filter.hide_archived && status == VideoStatus::Archived)
}

pub fn position_between(previous: Option<f64>, next: Option<f64>) -> f64 {
    match (previous, next) {
        (Some(a), Some(b)) => a + (b - a) / 2.0,
        (Some(a), None) => a + 1.0,
        (None, Some(b)) => b - 1.0,
        (None, None) => 0.0,
    }
}

pub fn column_name(column: Column, properties: &[PropertyDef]) -> Option<String> {
    match column {
        Column::Builtin(field) => Some(field.label().to_string()),
        Column::Custom(id) => properties.iter().find(|p| p.id == id).map(|p| p.name.clone()),
    }
}

pub fn default_width(column: Column, properties: &[PropertyDef]) -> f32 {
    match column {
        Column::Builtin(field) => match field {
            BuiltinField::Title => 300.0,
            BuiltinField::Tags => 220.0,
            BuiltinField::Script => 180.0,
            BuiltinField::Format | BuiltinField::Youtube => 130.0,
            BuiltinField::Channel => 170.0,
            _ => 140.0,
        },
        Column::Custom(id) => match properties.iter().find(|p| p.id == id) {
            Some(PropertyDef { kind: PropertyKind::Number, .. }) => 120.0,
            Some(PropertyDef { kind: PropertyKind::Checkbox, .. }) => 110.0,
            Some(PropertyDef { kind: PropertyKind::MultiSelect { .. } | PropertyKind::Url | PropertyKind::Text, .. }) => {
                200.0
            }
            _ => 150.0,
        },
    }
}

fn column_layout(column: Column, properties: &[PropertyDef], visible: bool) -> ColumnLayout {
    ColumnLayout { column, width: default_width(column, properties), visible }
}

fn search_terms(search: &str) -> Vec<String> {
    search.split_whitespace().map(str::to_lowercase).collect()
}

fn matches_filter(row: &VideoRow, filter: &FilterSpec, terms: &[String]) -> bool {
    let v = &row.video;
    if !status_visible(v.status, filter) || (!filter.formats.is_empty() && !filter.formats.contains(&v.format)) {
        return false;
    }
    if terms.is_empty() {
        return true;
    }
    let title = v.title.to_lowercase();
    let hook = v.hook.to_lowercase();
    let tags: Vec<String> = v.tags.iter().map(|t| t.to_lowercase()).collect();
    terms.iter().all(|t| title.contains(t.as_str()) || hook.contains(t.as_str()) || tags.iter().any(|tag| tag.contains(t.as_str())))
}

fn manual_order(a: &VideoRow, b: &VideoRow) -> Ordering {
    a.video
        .position
        .total_cmp(&b.video.position)
        .then_with(|| a.video.created_at.cmp(&b.video.created_at))
        .then_with(|| a.video.id.cmp(&b.video.id))
}

#[derive(Debug, PartialEq)]
enum SortKey {
    Empty,
    Text(String),
    Number(f64),
    Date(NaiveDate),
    Timestamp(DateTime<Utc>),
    Rank(usize),
    Ranks(Vec<usize>),
    Flag(bool),
}

impl SortKey {
    fn compare(&self, other: &Self, direction: SortDirection) -> Ordering {
        let ord = match (self, other) {
            (Self::Empty, Self::Empty) => return Ordering::Equal,
            (Self::Empty, _) => return Ordering::Greater,
            (_, Self::Empty) => return Ordering::Less,
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Date(a), Self::Date(b)) => a.cmp(b),
            (Self::Timestamp(a), Self::Timestamp(b)) => a.cmp(b),
            (Self::Rank(a), Self::Rank(b)) => a.cmp(b),
            (Self::Ranks(a), Self::Ranks(b)) => a.cmp(b),
            (Self::Flag(a), Self::Flag(b)) => a.cmp(b),
            _ => Ordering::Equal,
        };
        match direction {
            SortDirection::Ascending => ord,
            SortDirection::Descending => ord.reverse(),
        }
    }
}

fn text_key(text: &str) -> SortKey {
    let text = text.trim();
    if text.is_empty() { SortKey::Empty } else { SortKey::Text(text.to_lowercase()) }
}

fn sort_key(row: &VideoRow, column: Column, properties: &[PropertyDef]) -> SortKey {
    let v = &row.video;
    match column {
        Column::Builtin(field) => match field {
            BuiltinField::Title => text_key(&v.title),
            BuiltinField::Status => SortKey::Rank(VideoStatus::ALL.iter().position(|s| *s == v.status).unwrap_or(usize::MAX)),
            BuiltinField::Format => SortKey::Rank(VideoFormat::ALL.iter().position(|f| *f == v.format).unwrap_or(usize::MAX)),
            BuiltinField::PublishDate => v.publish_date.map_or(SortKey::Empty, SortKey::Date),
            BuiltinField::Tags => text_key(&v.tags.join(", ")),
            BuiltinField::Script => SortKey::Number(row.script_words as f64),
            BuiltinField::Edit => row.edit_status().map_or(SortKey::Empty, |r| SortKey::Rank(run_rank(r))),
            BuiltinField::Youtube => match row.youtube_state() {
                Some(YoutubeState::Live(_)) => SortKey::Rank(upload_rank(&UploadStatus::Done { video_id: String::new() })),
                Some(YoutubeState::Upload(u)) => SortKey::Rank(upload_rank(u)),
                None if row.left_youtube() => SortKey::Rank(LEFT_YOUTUBE_RANK),
                None => SortKey::Empty,
            },
            BuiltinField::Channel => v.publish.channel.as_ref().map_or(SortKey::Empty, |c| text_key(&c.name)),
            BuiltinField::CreatedAt => SortKey::Timestamp(v.created_at),
            BuiltinField::UpdatedAt => SortKey::Timestamp(v.updated_at),
        },
        Column::Custom(id) => match properties.iter().find(|p| p.id == id) {
            Some(p) => custom_sort_key(&p.kind, v.properties.get(&id)),
            None => SortKey::Empty,
        },
    }
}

fn custom_sort_key(kind: &PropertyKind, value: Option<&PropertyValue>) -> SortKey {
    let option_rank = |id: &str| kind.options().iter().position(|o| o.id == id);
    match (kind, value) {
        (PropertyKind::Checkbox, None) => SortKey::Flag(false),
        (_, None) => SortKey::Empty,
        (PropertyKind::Text, Some(PropertyValue::Text(t))) | (PropertyKind::Url, Some(PropertyValue::Url(t))) => {
            text_key(t)
        }
        (PropertyKind::Number, Some(PropertyValue::Number(n))) => SortKey::Number(*n),
        (PropertyKind::Select { .. }, Some(PropertyValue::Select(Some(id)))) => {
            option_rank(id).map_or(SortKey::Empty, SortKey::Rank)
        }
        (PropertyKind::MultiSelect { .. }, Some(PropertyValue::MultiSelect(ids))) => {
            let mut ranks: Vec<usize> = ids.iter().filter_map(|id| option_rank(id)).collect();
            ranks.sort_unstable();
            if ranks.is_empty() { SortKey::Empty } else { SortKey::Ranks(ranks) }
        }
        (PropertyKind::Date, Some(PropertyValue::Date(Some(d)))) => SortKey::Date(*d),
        (PropertyKind::Checkbox, Some(PropertyValue::Checkbox(c))) => SortKey::Flag(*c),
        _ => SortKey::Empty,
    }
}

fn run_rank(status: RunStatus) -> usize {
    match status {
        RunStatus::Queued => 0,
        RunStatus::Planning => 1,
        RunStatus::AwaitingApproval => 2,
        RunStatus::Rendering => 3,
        RunStatus::Succeeded => 4,
        RunStatus::Failed => 5,
        RunStatus::Cancelled => 6,
    }
}

fn upload_rank(status: &UploadStatus) -> usize {
    match status {
        UploadStatus::Pending => 0,
        UploadStatus::Uploading { .. } => 1,
        UploadStatus::Processing { .. } => 2,
        UploadStatus::Done { .. } => 3,
        UploadStatus::Failed { .. } => 4,
        UploadStatus::Cancelled => 5,
    }
}
