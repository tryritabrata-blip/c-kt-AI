//! Small, product-facing Markdown renderer for assistant/chat text.
//!
//! This intentionally supports the Markdown shape LLMs tend to emit without
//! exposing raw backend/provider metadata in the transcript.

#[derive(Clone, Copy, Debug)]
pub(crate) enum Tone {
    Body,
    Muted,
    Small,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Block {
    Paragraph(String),
    Heading { level: usize, text: String },
    UnorderedList(Vec<String>),
    OrderedList(Vec<(usize, String)>),
    Code(String),
    Quote(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InlineStyle {
    strong: bool,
    italic: bool,
    code: bool,
    link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineSegment {
    text: String,
    style: InlineStyle,
}

pub(crate) fn render(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, markdown: &str) {
    render_with_tone(ui, tokens, markdown, Tone::Body);
}

pub(crate) fn render_muted(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, markdown: &str) {
    render_with_tone(ui, tokens, markdown, Tone::Muted);
}

pub(crate) fn render_small(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, markdown: &str) {
    render_with_tone(ui, tokens, markdown, Tone::Small);
}

fn render_with_tone(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, markdown: &str, tone: Tone) {
    let blocks = parse_blocks(markdown);
    // Wrap the whole block stack in a vertical layout that fills the
    // bubble's available width. Without this, callers whose parent
    // context is horizontal (e.g. mid-stream chat bubble before the
    // engineering plan card takes over) lay each Block out as its own
    // narrow column — bullets end up side-by-side with one character
    // per row instead of stacking.
    ui.vertical(|ui| {
        ui.set_max_width(ui.available_width());
        let mut rendered = false;
        for block in blocks {
            if rendered {
                ui.add_space(4.0);
            }
            match block {
                Block::Paragraph(text) => render_inline(ui, tokens, &text, tone),
                Block::Heading { level, text } => render_heading(ui, tokens, level, &text, tone),
                Block::UnorderedList(items) => {
                    for item in items {
                        render_list_item(ui, tokens, "-", &item, tone);
                    }
                }
                Block::OrderedList(items) => {
                    for (number, item) in items {
                        render_list_item(ui, tokens, &format!("{number}."), &item, tone);
                    }
                }
                Block::Code(code) => render_code(ui, tokens, &code, tone),
                Block::Quote(text) => render_quote(ui, tokens, &text, tone),
            }
            rendered = true;
        }
    });
}

fn render_heading(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    level: usize,
    text: &str,
    tone: Tone,
) {
    let size = match (tone, level) {
        (Tone::Small, _) => 12.0,
        (_, 1) => 17.0,
        (_, 2) => 15.5,
        _ => 14.0,
    };
    ui.add(
        egui::Label::new(
            egui::RichText::new(strip_inline_markers(text))
                .strong()
                .size(size)
                .color(color_for_tone(tokens, tone)),
        )
        .wrap(),
    );
}

fn render_inline(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, text: &str, tone: Tone) {
    let segments = inline_segments(text);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        paint_segments(ui, tokens, segments, tone);
    });
}

fn render_list_item(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    marker: &str,
    text: &str,
    tone: Tone,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(
            egui::RichText::new(marker.to_string())
                .small()
                .color(tokens.text_3),
        );
        ui.spacing_mut().item_spacing.x = 0.0;
        paint_segments(ui, tokens, inline_segments(text), tone);
    });
}

fn render_quote(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, text: &str, tone: Tone) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(egui::RichText::new(">").small().color(tokens.text_3));
        ui.spacing_mut().item_spacing.x = 0.0;
        paint_segments(ui, tokens, inline_segments(text), tone);
    });
}

fn render_code(ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, code: &str, tone: Tone) {
    let color = match tone {
        Tone::Body => tokens.text_2,
        Tone::Muted | Tone::Small => tokens.text_3,
    };
    for line in code.lines() {
        let visible = if line.is_empty() { " " } else { line };
        ui.add(
            egui::Label::new(
                egui::RichText::new(visible.to_string())
                    .monospace()
                    .color(color)
                    .background_color(tokens.card_hover),
            )
            .wrap(),
        );
    }
}

fn paint_segments(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    segments: Vec<InlineSegment>,
    tone: Tone,
) {
    for segment in segments {
        if segment.text.is_empty() {
            continue;
        }
        ui.label(segment_text(tokens, tone, &segment));
    }
}

fn segment_text(tokens: &tokito_ui::Tokens, tone: Tone, segment: &InlineSegment) -> egui::RichText {
    let mut rich = egui::RichText::new(segment.text.clone()).color(if segment.style.link {
        tokens.accent
    } else {
        color_for_tone(tokens, tone)
    });
    match tone {
        Tone::Small => rich = rich.small(),
        Tone::Body | Tone::Muted => {}
    }
    if segment.style.strong {
        rich = rich.strong();
    }
    if segment.style.italic {
        rich = rich.italics();
    }
    if segment.style.code {
        rich = rich
            .monospace()
            .background_color(tokens.card_hover)
            .color(tokens.text_2);
    }
    if segment.style.link {
        rich = rich.underline();
    }
    rich
}

fn color_for_tone(tokens: &tokito_ui::Tokens, tone: Tone) -> egui::Color32 {
    match tone {
        Tone::Body => tokens.text,
        Tone::Muted => tokens.text_2,
        Tone::Small => tokens.text_2,
    }
}

fn parse_blocks(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph = Vec::<String>::new();
    let mut unordered = Vec::<String>::new();
    let mut ordered = Vec::<(usize, String)>::new();
    let mut quote = Vec::<String>::new();
    let mut code = Option::<Vec<String>>::None;

    for raw in markdown.replace("\r\n", "\n").lines() {
        let trimmed = raw.trim();

        if let Some(lines) = code.as_mut() {
            if is_fence(trimmed) {
                let text = lines.join("\n");
                blocks.push(Block::Code(text));
                code = None;
            } else {
                lines.push(raw.trim_end().to_string());
            }
            continue;
        }

        if is_fence(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_unordered(&mut unordered, &mut blocks);
            flush_ordered(&mut ordered, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            code = Some(Vec::new());
            continue;
        }

        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_unordered(&mut unordered, &mut blocks);
            flush_ordered(&mut ordered, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            continue;
        }

        if is_backend_detail_line(trimmed) {
            continue;
        }

        if let Some((level, text)) = parse_heading(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_unordered(&mut unordered, &mut blocks);
            flush_ordered(&mut ordered, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(Block::Heading {
                level,
                text: text.to_string(),
            });
            continue;
        }

        if let Some(item) = parse_unordered(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_ordered(&mut ordered, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            unordered.push(item.to_string());
            continue;
        }

        if let Some((number, item)) = parse_ordered(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_unordered(&mut unordered, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            ordered.push((number, item.to_string()));
            continue;
        }

        if let Some(item) = trimmed.strip_prefix('>') {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_unordered(&mut unordered, &mut blocks);
            flush_ordered(&mut ordered, &mut blocks);
            quote.push(item.trim().to_string());
            continue;
        }

        flush_unordered(&mut unordered, &mut blocks);
        flush_ordered(&mut ordered, &mut blocks);
        flush_quote(&mut quote, &mut blocks);
        paragraph.push(trimmed.to_string());
    }

    if let Some(lines) = code.take() {
        blocks.push(Block::Code(lines.join("\n")));
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    flush_unordered(&mut unordered, &mut blocks);
    flush_ordered(&mut ordered, &mut blocks);
    flush_quote(&mut quote, &mut blocks);

    blocks
}

fn flush_paragraph(paragraph: &mut Vec<String>, blocks: &mut Vec<Block>) {
    if !paragraph.is_empty() {
        blocks.push(Block::Paragraph(paragraph.join(" ")));
        paragraph.clear();
    }
}

fn flush_unordered(items: &mut Vec<String>, blocks: &mut Vec<Block>) {
    if !items.is_empty() {
        blocks.push(Block::UnorderedList(std::mem::take(items)));
    }
}

fn flush_ordered(items: &mut Vec<(usize, String)>, blocks: &mut Vec<Block>) {
    if !items.is_empty() {
        blocks.push(Block::OrderedList(std::mem::take(items)));
    }
}

fn flush_quote(lines: &mut Vec<String>, blocks: &mut Vec<Block>) {
    if !lines.is_empty() {
        blocks.push(Block::Quote(lines.join(" ")));
        lines.clear();
    }
}

fn is_fence(line: &str) -> bool {
    line.starts_with("```") || line.starts_with("~~~")
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let text = line.get(level..)?.trim_start();
    if text.is_empty() || text.len() == line.len() - level {
        return None;
    }
    Some((level, text.trim()))
}

fn parse_unordered(line: &str) -> Option<&str> {
    let item = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("+ "))?;
    Some(strip_checkbox(item.trim()))
}

fn parse_ordered(line: &str) -> Option<(usize, &str)> {
    let (prefix, rest) = line.split_once(". ")?;
    let number = prefix.parse::<usize>().ok()?;
    Some((number, strip_checkbox(rest.trim())))
}

fn strip_checkbox(item: &str) -> &str {
    item.strip_prefix("[ ] ")
        .or_else(|| item.strip_prefix("[x] "))
        .or_else(|| item.strip_prefix("[X] "))
        .unwrap_or(item)
}

fn is_backend_detail_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.starts_with("sent ~")
        || lower.starts_with("source:")
        || lower.starts_with("tool ")
        || lower.starts_with("handed off")
        || lower.starts_with("run complete")
        || lower.starts_with("runner aborted")
        || lower.starts_with("error in planner:")
        || lower.starts_with("error in schematic_editor:")
        || lower.starts_with("error in bom_editor:")
        || lower.contains("agent=")
        || lower.contains("model=")
        || lower.contains("llm=")
        || lower.contains("provider=")
}

fn inline_segments(text: &str) -> Vec<InlineSegment> {
    let mut out = Vec::new();
    parse_inline(text, InlineStyle::default(), &mut out);
    out
}

fn parse_inline(input: &str, style: InlineStyle, out: &mut Vec<InlineSegment>) {
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];

        if rest.starts_with('\\') {
            if let Some((_, ch)) = rest.char_indices().nth(1) {
                push_segment(out, &ch.to_string(), style);
                i += ch.len_utf8() + 1;
            } else {
                push_segment(out, "\\", style);
                i += 1;
            }
            continue;
        }

        if let Some((inner, consumed)) = delimited(rest, "`", "`") {
            let mut next_style = style;
            next_style.code = true;
            push_segment(out, inner, next_style);
            i += consumed;
            continue;
        }

        if let Some((inner, consumed)) =
            delimited(rest, "**", "**").or_else(|| delimited(rest, "__", "__"))
        {
            let mut next_style = style;
            next_style.strong = true;
            parse_inline(inner, next_style, out);
            i += consumed;
            continue;
        }

        if let Some((inner, consumed)) = delimited(rest, "*", "*") {
            let mut next_style = style;
            next_style.italic = true;
            parse_inline(inner, next_style, out);
            i += consumed;
            continue;
        }

        if let Some((label, consumed)) = parse_link(rest) {
            let mut next_style = style;
            next_style.link = true;
            parse_inline(label, next_style, out);
            i += consumed;
            continue;
        }

        let next = next_marker_offset(rest).unwrap_or(rest.len());
        push_segment(out, &rest[..next], style);
        i += next;
    }
}

fn delimited<'a>(input: &'a str, open: &str, close: &str) -> Option<(&'a str, usize)> {
    let inner_start = input.strip_prefix(open)?;
    if inner_start.starts_with(char::is_whitespace) {
        return None;
    }
    let close_at = inner_start.find(close)?;
    if close_at == 0 {
        return None;
    }
    let inner = &inner_start[..close_at];
    Some((inner, open.len() + close_at + close.len()))
}

fn parse_link(input: &str) -> Option<(&str, usize)> {
    let inner = input
        .strip_prefix("![")
        .or_else(|| input.strip_prefix('['))?;
    let label_end = inner.find("](")?;
    let after_label = &inner[label_end + 2..];
    let url_end = after_label.find(')')?;
    Some((
        &inner[..label_end],
        input.len() - after_label[url_end + 1..].len(),
    ))
}

fn next_marker_offset(input: &str) -> Option<usize> {
    ["\\", "`", "**", "__", "*", "![", "["]
        .iter()
        .filter_map(|marker| input.find(marker))
        .filter(|idx| *idx > 0)
        .min()
}

fn push_segment(out: &mut Vec<InlineSegment>, text: &str, style: InlineStyle) {
    if text.is_empty() {
        return;
    }
    if style.code {
        out.push(InlineSegment {
            text: text.to_string(),
            style,
        });
        return;
    }
    for part in text.split_inclusive(char::is_whitespace) {
        if !part.is_empty() {
            out.push(InlineSegment {
                text: part.to_string(),
                style,
            });
        }
    }
}

fn strip_inline_markers(text: &str) -> String {
    inline_segments(text)
        .into_iter()
        .map(|segment| segment.text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_blocks_removes_backend_lines() {
        let blocks = parse_blocks(
            "Sent ~7 KB to xai\n# Plan\nSource: datasheet\n- **Pick** resistor\nmodel=grok\n",
        );
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Plan".into()
                },
                Block::UnorderedList(vec!["**Pick** resistor".into()])
            ]
        );
    }

    #[test]
    fn inline_parser_handles_common_markdown() {
        let segments = inline_segments("Use **330 ohm** and `VCC` [details](https://x.test)");
        assert!(segments
            .iter()
            .any(|segment| segment.text == "330 " && segment.style.strong));
        assert!(segments
            .iter()
            .any(|segment| segment.text == "VCC" && segment.style.code));
        assert!(segments
            .iter()
            .any(|segment| segment.text == "details" && segment.style.link));
        assert!(!segments
            .iter()
            .any(|segment| segment.text.contains("https://")));
    }

    #[test]
    fn parser_keeps_underscore_identifiers_plain() {
        let text = strip_inline_markers("Connect `V_IN` to LED_A before *enable*.");
        assert_eq!(text, "Connect V_IN to LED_A before enable.");
    }
}
