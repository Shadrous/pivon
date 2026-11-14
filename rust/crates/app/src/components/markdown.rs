//! Markdown rendering for assistant answers (CommonMark subset: paragraphs,
//! headings, emphasis, inline code, code blocks, lists, quotes and links).

use crate::theme::*;
use gpui::{
    div, prelude::*, px, AnyElement, App, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StyledText, UnderlineStyle,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;

#[derive(Default)]
struct Inline {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}

enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    Code(String),
    ListItem {
        depth: usize,
        marker: String,
        inline: Inline,
    },
    Quote(Inline),
    Rule,
}

#[derive(Default)]
struct InlineState {
    bold: usize,
    italic: usize,
    code: bool,
    link: Option<(usize, String)>,
}

fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current: Option<Inline> = None;
    let mut state = InlineState::default();
    let mut heading: Option<u8> = None;
    let mut in_quote = 0usize;
    let mut code: Option<String> = None;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut pending_marker: Option<String> = None;

    let flush = |current: &mut Option<Inline>,
                 blocks: &mut Vec<Block>,
                 heading: Option<u8>,
                 in_quote: usize,
                 pending_marker: &mut Option<String>,
                 depth: usize| {
        if let Some(inline) = current.take() {
            if inline.text.trim().is_empty() && pending_marker.is_none() {
                return;
            }
            if let Some(marker) = pending_marker.take() {
                blocks.push(Block::ListItem {
                    depth,
                    marker,
                    inline,
                });
            } else if let Some(level) = heading {
                blocks.push(Block::Heading(level, inline));
            } else if in_quote > 0 {
                blocks.push(Block::Quote(inline));
            } else {
                blocks.push(Block::Paragraph(inline));
            }
        }
    };

    for event in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Paragraph) => {
                current.get_or_insert_with(Inline::default);
            }
            Event::End(TagEnd::Paragraph) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
            }
            Event::Start(Tag::Heading { level, .. }) => {
                heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    _ => 3,
                });
                current = Some(Inline::default());
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                heading = None;
            }
            Event::Start(Tag::BlockQuote(_)) => in_quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => in_quote = in_quote.saturating_sub(1),
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                let _ = matches!(kind, CodeBlockKind::Fenced(_));
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(text) = code.take() {
                    blocks.push(Block::Code(text.trim_end_matches('\n').to_string()));
                }
            }
            Event::Start(Tag::List(start)) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}.");
                        *n += 1;
                        marker
                    }
                    _ => "•".to_string(),
                };
                pending_marker = Some(marker);
                current = Some(Inline::default());
            }
            Event::End(TagEnd::Item) => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
            }
            Event::Start(Tag::Strong) => state.bold += 1,
            Event::End(TagEnd::Strong) => state.bold = state.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => state.italic += 1,
            Event::End(TagEnd::Emphasis) => state.italic = state.italic.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => {
                let start = current.as_ref().map(|c| c.text.len()).unwrap_or(0);
                state.link = Some((start, dest_url.to_string()));
            }
            Event::End(TagEnd::Link) => {
                if let (Some((start, url)), Some(inline)) = (state.link.take(), current.as_mut()) {
                    let end = inline.text.len();
                    if end > start {
                        inline.links.push((start..end, url));
                    }
                }
            }
            Event::Text(text) => {
                if let Some(code) = code.as_mut() {
                    code.push_str(&text);
                    continue;
                }
                push_text(
                    current.get_or_insert_with(Inline::default),
                    &text,
                    &state,
                    false,
                );
            }
            Event::Code(text) => {
                push_text(
                    current.get_or_insert_with(Inline::default),
                    &text,
                    &state,
                    true,
                );
            }
            Event::SoftBreak => {
                if let Some(inline) = current.as_mut() {
                    inline.text.push(' ');
                }
            }
            Event::HardBreak => {
                if let Some(inline) = current.as_mut() {
                    inline.text.push('\n');
                }
            }
            Event::Rule => {
                flush(
                    &mut current,
                    &mut blocks,
                    heading,
                    in_quote,
                    &mut pending_marker,
                    lists.len(),
                );
                blocks.push(Block::Rule);
            }
            _ => {}
        }
    }
    if let Some(text) = code.take() {
        blocks.push(Block::Code(text));
    }
    flush(
        &mut current,
        &mut blocks,
        heading,
        in_quote,
        &mut pending_marker,
        lists.len(),
    );
    blocks
}

fn push_text(inline: &mut Inline, text: &str, state: &InlineState, code: bool) {
    let start = inline.text.len();
    inline.text.push_str(text);
    let end = inline.text.len();
    let mut style = HighlightStyle::default();
    let mut styled = false;
    if state.bold > 0 {
        style.font_weight = Some(FontWeight::SEMIBOLD);
        styled = true;
    }
    if state.italic > 0 {
        style.font_style = Some(FontStyle::Italic);
        styled = true;
    }
    if code || state.code {
        style.font_weight = Some(FontWeight::MEDIUM);
        styled = true;
    }
    if styled && end > start {
        inline.highlights.push((start..end, style));
    }
}

fn inline_element(id: ElementId, inline: Inline, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut highlights = inline.highlights;
    for (range, _) in &inline.links {
        highlights.push((
            range.clone(),
            HighlightStyle {
                color: Some(theme.accent),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(theme.accent),
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    highlights.sort_by_key(|(range, _)| range.start);
    let highlights = merge_non_overlapping(highlights);
    let text: SharedString = inline.text.into();
    let styled = StyledText::new(text).with_highlights(highlights);
    if inline.links.is_empty() {
        return styled.into_any_element();
    }
    let ranges: Vec<Range<usize>> = inline.links.iter().map(|(r, _)| r.clone()).collect();
    let urls: Vec<String> = inline.links.into_iter().map(|(_, url)| url).collect();
    InteractiveText::new(id, styled)
        .on_click(ranges, move |index, _, cx| {
            if let Some(url) = urls.get(index) {
                if let Err(error) = piertanova_api::desktop::open_source_url(url) {
                    crate::state::notify_error(cx, format!("Could not open link: {error}"));
                }
            }
        })
        .into_any_element()
}

/// GPUI highlights must not overlap; keep the first style for a byte range.
fn merge_non_overlapping(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (range, style) in highlights {
        let Some((last, last_style)) = out.last_mut() else {
            out.push((range, style));
            continue;
        };
        if range.start >= last.end {
            out.push((range, style));
        } else if range.start == last.start && range.end == last.end {
            *last_style = last_style.highlight(style);
        } else if range.end > last.end {
            let start = last.end;
            out.push((start..range.end, style));
        }
    }
    out
}

/// Render markdown into a vertical stack.
pub fn render(id: &str, source: &str, cx: &App) -> impl IntoElement {
    let theme = *cx.theme();
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .text_size(TEXT_BODY)
        .line_height(px(22.))
        .text_color(theme.ink)
        .children(parse(source).into_iter().enumerate().map(|(index, block)| {
            let element_id = ElementId::Name(format!("{id}-md-{index}").into());
            match block {
                Block::Paragraph(inline) => div()
                    .child(inline_element(element_id, inline, cx))
                    .into_any_element(),
                Block::Heading(level, inline) => div()
                    .pt(SPACE_1)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(match level {
                        1 => TEXT_SUBTITLE,
                        2 => TEXT_BODY_LARGE,
                        _ => TEXT_BODY,
                    })
                    .child(inline_element(element_id, inline, cx))
                    .into_any_element(),
                Block::Code(text) => div()
                    .id(element_id)
                    .px(SPACE_3)
                    .py(SPACE_2)
                    .rounded(RADIUS_SM)
                    .bg(theme.surface_sunken)
                    .border_1()
                    .border_color(theme.stroke)
                    .font_family(FONT_MONO)
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .overflow_x_scroll()
                    .child(text)
                    .into_any_element(),
                Block::ListItem {
                    depth,
                    marker,
                    inline,
                } => div()
                    .flex()
                    .gap(SPACE_2)
                    .pl(px(16. * depth.saturating_sub(1) as f32))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(16.))
                            .text_color(theme.ink_muted)
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(inline_element(element_id, inline, cx)),
                    )
                    .into_any_element(),
                Block::Quote(inline) => div()
                    .pl(SPACE_3)
                    .border_l_2()
                    .border_color(theme.stroke_control)
                    .text_color(theme.ink_muted)
                    .child(inline_element(element_id, inline, cx))
                    .into_any_element(),
                Block::Rule => div().h(px(1.)).bg(theme.stroke).into_any_element(),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_blocks() {
        let blocks = parse("# Title\n\nSome **bold** and `code`.\n\n- one\n- two\n\n```\nfn x() {}\n```\n\n> quoted");
        assert!(matches!(blocks[0], Block::Heading(1, _)));
        assert!(matches!(blocks[1], Block::Paragraph(_)));
        assert!(matches!(blocks[2], Block::ListItem { .. }));
        assert!(matches!(blocks[3], Block::ListItem { .. }));
        assert!(matches!(blocks[4], Block::Code(_)));
        assert!(matches!(blocks[5], Block::Quote(_)));
    }

    #[test]
    fn ordered_lists_number_items() {
        let blocks = parse("1. a\n2. b");
        let markers: Vec<_> = blocks
            .iter()
            .filter_map(|b| match b {
                Block::ListItem { marker, .. } => Some(marker.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(markers, vec!["1.", "2."]);
    }

    #[test]
    fn links_are_recorded_with_ranges() {
        let blocks = parse("See [docs](https://example.org) now");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!()
        };
        assert_eq!(&inline.text[inline.links[0].0.clone()], "docs");
    }
}
